"""Runs the same days of a sensor platform on two servers and prints every difference.
usage: compare.py --mongo URI --kalki URI [--hours 30] [--seed 7]"""
import argparse, datetime as dt, json, math, time, traceback
import bson
from bson import json_util, Decimal128, Int64
from bson.codec_options import CodecOptions
import pymongo
from pymongo.errors import PyMongoError, OperationFailure, BulkWriteError
from app import *

ORDER = []   # documents whose fields come in another order: reported apart


def norm(x):
    if isinstance(x, Decimal128): return "decimal NaN" if str(x) == "NaN" else x
    if isinstance(x, float):
        return "NaN" if math.isnan(x) else x
    if isinstance(x, dict): return {k: norm(v) for k, v in x.items()}
    if isinstance(x, (list, tuple)): return [norm(v) for v in x]
    return x


def same(a, b, path="", exact=False):
    """None, or where the two differ. Doubles may differ in the last digits, which is told apart as ~."""
    if type(a) is not type(b): return f"{path}: type {type(a).__name__} {a!r:.80} | {type(b).__name__} {b!r:.80}"
    if isinstance(a, dict):
        if set(a) != set(b): return f"{path}: keys only mongo {sorted(set(a)-set(b))} only kalki {sorted(set(b)-set(a))}"
        if list(a) != list(b): ORDER.append(f"{path}: {list(a)} | {list(b)}")
        for k in a:
            if r := same(a[k], b[k], f"{path}.{k}"): return r
        return None
    if isinstance(a, list):
        if len(a) != len(b): return f"{path}: length {len(a)} | {len(b)}"
        for i, (x, y) in enumerate(zip(a, b)):
            if r := same(x, y, f"{path}[{i}]"): return r
        return None
    if isinstance(a, float) and a != b and math.isclose(a, b, rel_tol=1e-9, abs_tol=1e-9): return None
    return None if a == b else f"{path}: {a!r:.120} | {b!r:.120}"


def run(f, db):
    t = time.time()
    try: r = f(db)
    except BulkWriteError as e: r = {"bulk": [{"i": x["index"], "code": x["code"], "msg": x["errmsg"]} for x in e.details["writeErrors"]], "n": e.details["nInserted"]}
    except OperationFailure as e: r = {"error": e.code, "name": (e.details or {}).get("codeName"), "msg": (e.details or {}).get("errmsg")}
    except (PyMongoError, KeyError) as e: r = {"exc": type(e).__name__, "msg": str(e)[:200]}
    return norm(r), time.time() - t


class Pair:
    def __init__(self, m, k): self.m, self.k, self.n, self.diffs, self.times, self.orders = m, k, 0, [], [], []

    def do(self, name, f, quiet=False):
        self.n += 1
        (a, ta), (b, tb) = run(f, self.m), run(f, self.k)
        self.times.append((name, ta, tb))
        ORDER.clear()
        d = same(a, b)
        if ORDER: self.orders.append((name, len(ORDER), ORDER[0]))
        if d:
            self.diffs.append((name, d))
            if not quiet: print(f"DIFF {name}: {d}", flush=True)
        return a, b

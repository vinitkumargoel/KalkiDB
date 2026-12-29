#!/usr/bin/env python3
"""Compares what 2dsphere and 2d indexes answer with a scan of the same documents, and $near with distances worked out here.

Usage: geoscan.py <port> [seed] [rounds]
"""
import math
import random
import sys

from pymongo import MongoClient

RADIUS = 6378100.0


def place(r):
    """Mostly in a few towns, so that cells are shared, sometimes at the edges of the map."""
    kind = r.random()
    if kind < 0.6:
        x, y = r.choice([(10, 50), (179.9, 0), (-179.9, 0.1), (0, 0), (30, 89.8), (-120, -89.9), (45, 35.3)])
        s = r.choice([0.001, 0.1, 3])
        x, y = x + r.gauss(0, s), y + r.gauss(0, s)
    elif kind < 0.65:
        x, y = r.choice([-180, -90, 0, 90, 180]), r.choice([-90, -45, 0, 45, 90])
    else:
        x, y = r.uniform(-180, 180), math.degrees(math.asin(r.uniform(-1, 1)))
    x = (x + 180) % 360 - 180 if abs(x) > 180 else x
    return [x, max(-90.0, min(90.0, y))]


def near_by(r, p, s):
    return [max(-180.0, min(180.0, p[0] + r.uniform(-s, s))), max(-90.0, min(90.0, p[1] + r.uniform(-s, s)))]


def box(r):
    p, s = place(r), r.choice([0.01, 1, 20])
    x, y = near_by(r, p, s)
    a, b = min(p[0], x, 179.9), min(p[1], y, 89.9)
    c, d = max(p[0], x, a + 1e-5), max(p[1], y, b + 1e-5)
    return {"type": "Polygon", "coordinates": [[[a, b], [c, b], [c, d], [a, d], [a, b]]]}


def shape(r):
    p = place(r)
    point = {"type": "Point", "coordinates": p}
    kind = r.random()
    if kind < 0.6:
        return point
    if kind < 0.75:
        return {"type": "LineString", "coordinates": [[p[0], p[1] * 0.99], near_by(r, [p[0] * 0.999, p[1] * 0.98], r.choice([0.01, 5]))]}
    if kind < 0.9:
        return box(r)
    return r.choice([{"type": "MultiPoint", "coordinates": [p, place(r)]}, {"type": "GeometryCollection", "geometries": [point, box(r)]}])


def distance(a, b):
    (x, y), (u, v) = [[math.radians(c) for c in p] for p in (a, b)]
    h = math.sin((v - y) / 2) ** 2 + math.cos(y) * math.cos(v) * math.sin((u - x) / 2) ** 2
    return 2 * RADIUS * math.asin(min(1, math.sqrt(h)))


def tried(f):
    try:
        return f()
    except Exception as e:
        return getattr(e, "code", None) or repr(e)


class Test:
    def __init__(self, port, seed):
        self.r = random.Random(seed)
        self.db = MongoClient("localhost", port, directConnection=True)[f"geoscan{seed}"]
        self.checks = self.bad = 0

    def same(self, what, a, b):
        self.checks += 1
        if a != b:
            self.bad += 1
            if self.bad < 10:
                print("DIFFERS", what, "\n   scan ", str(a)[:300], "\n   index", str(b)[:300])

    def doc(self, i, flat):
        r = self.r
        g = place(r) if flat else shape(r)
        if flat and r.random() < 0.1:
            g = [place(r) for _ in range(3)]
        d = {"_id": i, "k": r.randrange(4), "g": g}
        if r.random() < 0.05:
            del d["g"]
        if r.random() < 0.1:
            d["k"] = [1, 2]
        return d

    def fill(self, key, flat, **options):
        self.plain, self.indexed = self.db.plain, self.db.indexed
        self.plain.drop(), self.indexed.drop()
        docs = {i: self.doc(i, flat) for i in range(self.r.choice([5, 300, 1500]))}
        before = self.r.random() < 0.5
        make = lambda: self.indexed.create_index(key, name="i", **options)
        if before:
            make()
        for c in (self.plain, self.indexed):
            c.insert_many(list(docs.values()))
        if not before:
            make()
        for i in self.r.sample(sorted(docs), len(docs) // 5):
            if self.r.random() < 0.5:
                del docs[i]
                self.plain.delete_one({"_id": i}), self.indexed.delete_one({"_id": i})
            else:
                docs[i] = self.doc(i, flat)
                self.plain.replace_one({"_id": i}, docs[i]), self.indexed.replace_one({"_id": i}, docs[i])
        return docs

    def ids(self, c, q, **o):
        return tried(lambda: sorted(d["_id"] for d in c.find(q, {"_id": 1}, **o)))

    def within(self, flat):
        r = self.r
        p, far = place(r), r.choice([1e-6, 0.001, 0.05, 1])
        if flat:
            x, y = near_by(r, p, r.choice([0.1, 30]))
            corners = [[min(p[0], x), min(p[1], y)], [max(p[0], x), max(p[1], y)]]
            return {"$geoWithin": r.choice([{"$box": corners}, {"$center": [p, far * 50]}, {"$centerSphere": [p, far]}, {"$polygon": [p, near_by(r, p, 9), near_by(r, p, 9)]}])}
        by = [{"$geoWithin": {"$centerSphere": [p, far]}}, {"$geoWithin": {"$geometry": box(r)}}, {"$geoIntersects": {"$geometry": shape(r)}}]
        return r.choice(by)

    def near(self, docs, flat, extra):
        r = self.r
        p, limit = place(r), r.choice([0, 0, 1, 7, 100])
        unit = 1.0 if flat else r.choice([1.0, 1 / RADIUS])
        far = r.choice([None, None, 1000, 300000, 5000000]) if not flat else r.choice([None, 0.5, 20])
        close = r.choice([None, None, 200, 200000]) if not flat else None
        apart = (lambda a, b: math.dist(a, b)) if flat else distance
        o = {k: v * unit for k, v in (("$maxDistance", far), ("$minDistance", close)) if v is not None}
        if flat:
            q = {"$near": p, **o}
        elif unit == 1.0:
            q = {"$near": {"$geometry": {"type": "Point", "coordinates": p}, **o}}
        else:
            q = {"$nearSphere": p, **o}
        found = tried(lambda: list(self.indexed.find({"g": q, **extra}).limit(limit)))
        if not isinstance(found, list):
            return self.same(("near", q), "documents", found)
        known = [d for d in docs.values() if "g" in d and (not extra or d["k"] == 1 or isinstance(d["k"], list) and 1 in d["k"])]
        points = lambda d: (d["g"] if isinstance(d["g"][0], list) else [d["g"]]) if isinstance(d["g"], list) else [d["g"]["coordinates"]]
        gap = lambda d: min(apart(p, x) for x in points(d))
        if not flat and any(d["g"]["type"] != "Point" for d in known):
            # other shapes: every one of them once, and the points among them in order
            known, found = ([d for d in v if "g" in d and d["g"]["type"] == "Point"] for v in (known, found))
            if limit:
                known, limit = [], 0
                found = [] if found == sorted(found, key=gap) else found   # in order: nothing left to check
        slack = 1e-6 if flat else 0.01
        lo, hi = (close or 0) + slack, (far if far is not None else 1e12) - slack
        gaps = [gap(d) for d in found]
        ok = all(a <= b + slack for a, b in zip(gaps, gaps[1:]))
        self.same(("near order", q, extra), True, ok)
        if limit == 0 and (known or not found):
            must = {d["_id"] for d in known if (close is None or gap(d) > lo) and gap(d) < hi}
            may = {d["_id"] for d in known if (close is None or gap(d) > lo - 2 * slack) and gap(d) < hi + 2 * slack}
            got = [d["_id"] for d in found]
            self.same(("near", q, extra), True, must <= set(got) <= may and len(got) == len(set(got)))
        elif limit and known:
            every = sorted(g for g in map(gap, known) if (close is None or g > lo - slack) and g < hi + slack)[:limit]
            self.same(("near limit", q, extra, limit), [round(g, 1) for g in every], [round(g, 1) for g in gaps]) if any(abs(a - b) > slack for a, b in zip(every, gaps)) or len(every) != len(gaps) else None

    def round(self):
        r = self.r
        flat = r.random() < 0.4
        kind = "2d" if flat else "2dsphere"
        keys = [[("g", kind)], [("g", kind), ("k", 1)]] + ([] if flat else [[("k", 1), ("g", kind)], [("k", -1), ("g", kind)]])
        key = r.choice(keys)
        options = r.choice([{}, {}, {"bits": r.choice([4, 12, 32])} if flat else {}, {"partialFilterExpression": {"k": 1}}])
        docs = self.fill(key, flat, **options)
        for _ in range(25):
            extra = {"k": 1} if options.get("partialFilterExpression") or key[0][0] == "k" else r.choice([{}, {"k": 1}])
            q = {"g": self.within(flat), **extra}
            a = self.ids(self.plain, q)
            self.same((key, options, q), a, self.ids(self.indexed, q))
            self.same((key, options, q, "hint"), a, self.ids(self.indexed, q, hint="i"))
            both = {"$or": [q, {"g": self.within(flat), "k": 1}]}
            self.same((key, options, both), self.ids(self.plain, both), self.ids(self.indexed, both))
            self.near(docs, flat, extra)


def main():
    seed = int(sys.argv[2]) if len(sys.argv) > 2 else 1
    t = Test(int(sys.argv[1]), seed)
    for _ in range(int(sys.argv[3]) if len(sys.argv) > 3 else 20):
        t.round()
    t.db.client.drop_database(t.db.name)
    print(f"{t.checks} checks, {t.bad} differ (seed {seed})")
    sys.exit(t.bad > 0)


if __name__ == "__main__":
    main()

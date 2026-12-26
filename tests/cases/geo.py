"""Geospatial queries. Needs a server built with --features geo-scan while there are no real 2d and 2dsphere indexes.
Random shapes come from a fixed seed; GEO_SEED and GEO_ROUNDS in the environment change how much is tried."""
import math, os, random
R = random.Random(int(os.environ.get('GEO_SEED', 1)))
ROUNDS = int(os.environ.get('GEO_ROUNDS', 60))

def pt(c): return {'type': 'Point', 'coordinates': c}
def ln(c): return {'type': 'LineString', 'coordinates': c}
def pg(*r): return {'type': 'Polygon', 'coordinates': [list(x) for x in r]}
def big(r): return {'type': 'Polygon', 'coordinates': [r], 'crs': {'type': 'name', 'properties': {'name': 'urn:x-mongodb:crs:strictwinding:EPSG:4326'}}}
def coll(*g): return {'type': 'GeometryCollection', 'geometries': list(g)}
def box(a, b, c, d): return [[a, b], [c, b], [c, d], [a, d], [a, b]]
def wrap(x): return (x + 540) % 360 - 180

def star(cx, cy, r, n, rough=0.6):
    """A ring around a point: a star shape in degrees, or squeezed towards a pole."""
    v = []
    for i in range(n):
        a = 2 * math.pi * (i + R.random() * 0.8) / n
        q = r * (1 - rough * R.random())
        y = max(-90, min(90, cy + q * math.sin(a)))
        v.append([wrap(cx + q * math.cos(a) / max(0.05, math.cos(math.radians(cy)))), y])
    return v + [v[0]]
def disc(cx, cy, r, n):
    """A regular ring, true on the sphere, that can hold a pole."""
    p, l, v = math.radians(cy), math.radians(cx), []
    for i in range(n):
        a, d = 2 * math.pi * i / n, math.radians(r)
        y = math.asin(math.sin(p) * math.cos(d) + math.cos(p) * math.sin(d) * math.cos(-a))
        x = l + math.atan2(math.sin(-a) * math.sin(d) * math.cos(p), math.cos(d) - math.sin(p) * math.sin(y))
        v.append([wrap(math.degrees(x)), math.degrees(y)])
    return v + [v[0]]

# ---- places: a grid where borders are shared exactly, and clouds around the difficult spots ----
SPOTS = [(0, 0), (10, 50), (180, 0), (-180, 60), (0, 90), (45, -90), (-73.97, 40.77), (120, -35), (90, 0), (45, 35.264389682754654)]
grid = [[x, y] for x in range(-6, 7) for y in range(-6, 7)]
def cloud(n, spread):
    x, y = R.choice(SPOTS)
    return [[wrap(x + R.uniform(-spread, spread)), max(-90, min(90, y + R.uniform(-spread, spread)))] for _ in range(n)]
points = grid + [[x, y] for x in (-180, -90, 0, 90, 180) for y in (-90, -45, 0, 45, 90)]
for s in (1e-7, 1e-3, 1, 8, 30, 90): points += cloud(20, s) + cloud(20, s)
points += [[R.uniform(-180, 180), math.degrees(math.asin(R.uniform(-1, 1)))] for _ in range(300)]

def ring():
    x, y = R.choice(SPOTS)
    s = R.choice([0.001, 0.5, 3, 10, 30])
    x, y = wrap(x + R.uniform(-s, s)), max(-89, min(89, y + R.uniform(-s, s)))
    return R.choice([star, lambda *a: disc(*a)])(x, y, s, R.choice([3, 4, 5, 8, 20]))
def cell():
    a, b = R.randint(-6, 4), R.randint(-6, 4)
    return box(a, b, a + R.randint(1, 4), b + R.randint(1, 4))
def shape():
    k = R.randrange(12)
    if k < 3: return pg(ring())
    if k < 5: return pg(cell())
    if k == 5:
        x, y = R.uniform(-20, 20), R.uniform(-20, 20)
        return pg(disc(x, y, 8, 7), disc(x, y, R.choice([2, 5]), 5))
    if k == 6: return ln(ring()[:-1])
    if k == 7: return ln([[R.randint(-6, 6), R.randint(-6, 6)] for _ in range(2)] + [[7, 7]])
    if k == 8: return {'type': 'MultiPoint', 'coordinates': R.sample(points, 3)}
    if k == 9: return {'type': 'MultiPolygon', 'coordinates': [[cell()], [ring()]]}
    if k == 10: return {'type': 'MultiLineString', 'coordinates': [ring()[:3], [[0, 0], [3, 3]]]}
    return coll(pt(R.choice(points)), pg(cell()), ln([[1, 1], [2, 5]]))
shapes = [shape() for _ in range(400)]
def lats(c): return [abs(c[1])] if not isinstance(c[0], list) else [y for x in c for y in lats(x)]
# an index refuses borders that cross themselves, as stars near a pole can
tame = [s for s in shapes if 'coordinates' not in s or max(lats(s['coordinates'])) < 65][:200] + [pg(disc(x, y, r, 9)) for x, y in SPOTS for r in (0.01, 4)]

odd = [None, 5, 'x', [], {}, [1], [1, 2, 3], ['a', 1], [1, 'a'], {'x': 1, 'y': 2}, {'x': 1, 'y': 2, 'z': 3}, {'x': 1}, {'lng': 1, 'lat': 2}, [200, 0], [1, 2, 'x'], [[1, 2], [3, 4]], [[1, 2], 5], [{'x': 1, 'y': 2}],
    pt([200, 0]), pt([1]), pt([1, 2, 3]), pt([1, 'a']), pt([1, 2]), {'type': 'Point'}, {'type': 'point', 'coordinates': [1, 2]}, {'coordinates': [1, 2]}, {'coordinates': [1, 2], 'type': 'Point'}, {'type': 'Point', 'coordinates': [1, 2], 'extra': 1},
    {'type': 'Point', 'coordinates': {'x': 1, 'y': 2}}, ln([[1, 1]]), ln([[1, 1], [1, 1]]), ln([[1, 1], [3, 3]]), pg(box(0, 0, 2, 2)[:-1]), pg(box(0, 0, 2, 2)), pg([[0, 0], [2, 2], [2, 0], [0, 2], [0, 0]]), pg([[0, 0], [1, 1], [0, 0]]), pg([[0, 0], [2, 0], [2, 0], [2, 2], [0, 0]]),
    pg(box(0, 0, 4, 4), box(1, 1, 2, 2)), pg(box(1, 1, 2, 2), box(0, 0, 4, 4)), pg(box(0, 0, 4, 4), box(0, 0, 4, 4)), pg(box(0, 0, 4, 4), box(5, 5, 6, 6)), pg(box(0, 0, 4, 4), box(1, 1, 3, 3), box(2, 2, 3.5, 3.5)), {'type': 'Polygon', 'coordinates': []},
    big(box(0, 0, 4, 4)), big(box(0, 0, 4, 4)[::-1]), {'type': 'MultiPoint', 'coordinates': [[1, 2], [3, 4]]}, {'type': 'MultiPoint', 'coordinates': []}, coll(), coll(pt([1, 2]), ln([[0, 0], [1, 1]])), coll(coll(pt([1, 2]))), {'type': 'GeometryCollection'},
    {'type': 'Feature', 'geometry': pt([1, 2])}, [pt([1, 2]), pt([3, 4])], {'a': 1, 'b': 2}, {'type': 5, 'coordinates': 1}, dict(pt([1, 2]), crs={'type': 'name', 'properties': {'name': 'EPSG:4326'}}), dict(pt([1, 2]), crs={'type': 'name', 'properties': {'name': 'EPSG:99'}}), [float('nan'), 1], [float('inf'), 1], {'x': 1, 'y': 2, 'type': 'Point'}]
nested = [{'p': {'q': [1, 1]}}, {'p': [{'q': [1, 1]}, {'q': [50, 50]}]}, {'p': [{'q': pt([1, 1])}, 5]}, {'p': [[{'q': [1, 1]}]]}, {'p': {'q': [[1, 1], [9, 9]]}}, {'p': {'q': [{'x': 1, 'y': 1}]}}, {'p': [1, 1]}, {}, {'p': {'q': []}}]

DATA = {
    'pts': [{'_id': i, 'g': pt(p), 'l': p} for i, p in enumerate(points)],
    'shp': [{'_id': i, 'g': s} for i, s in enumerate(shapes)],
    'odd': [{'_id': i, 'g': g} for i, g in enumerate(odd)] + [dict(d, _id=100 + i) for i, d in enumerate(nested)],
    'ns': [{'_id': i, 'g': pt(p), 'k': i % 3, 'l': p, 'a': [{'g': pt(p)}, {'g': pt([p[1] / 2, p[0] / 2])}]} for i, p in enumerate(points[:400])],
    'nm': [{'_id': i, 'g': s} for i, s in enumerate(tame)],
    'flat': [{'_id': i, 'l': p, 'm': [p, [p[1], p[0] / 2]]} for i, p in enumerate(points) if abs(p[1]) < 180 and p[0] < 180],
    'none': [{'_id': 1, 'g': [1, 1]}], 'two': [{'_id': 1, 'g': [1, 1], 'h': [2, 2]}], 'empty': [],
}
def SETUP(db):
    for c, k in [('ns', 'g'), ('ns', 'a.g'), ('nm', 'g'), ('flat', 'l'), ('flat', 'm'), ('two', 'g'), ('two', 'h')]:
        db[c].create_index([(k, '2d' if c in ('flat', 'two') else '2dsphere')])
    db.ns.create_index('k')

ids = {'projection': {'_id': 1}, 'sort': {'_id': 1}, 'batchSize': 100000}
def q(c, f, **o): return (c, dict({'find': f}, **dict(ids, **o)))
def geo(op, s): return {'g': {op: {'$geometry': s}}}
CASES = []

# ---- shapes against shapes ----
def every(s):
    CASES.append(q('pts', geo('$geoWithin', s)))
    CASES.append(q('pts', geo('$geoIntersects', s)))
    CASES.append(q('shp', geo('$geoWithin', s)))
    CASES.append(q('shp', geo('$geoIntersects', s)))
for r in range(ROUNDS):
    every(shape())
    every(pg(ring()))
    ball = big(ring())
    if r % 3 == 0: ball['coordinates'][0].reverse()
    every(ball)
    x, y = R.choice(points)
    cap = {'g': {'$geoWithin': {'$centerSphere': [[x, y], R.choice([0, 1e-9, 0.001, 0.02, 0.1, 0.5, 1.5, 1.6, 3, 3.2])]}}}
    CASES.extend([q('pts', cap), q('shp', cap)])
    CASES.append(q('pts', geo('$geoIntersects', pt([x, y]))))
    CASES.append(q('shp', geo('$geoIntersects', pt([x, y]))))
    c = [R.randint(-7, 7), R.randint(-7, 7)]
    for f in ({'$box': [c, [R.randint(-7, 7), R.uniform(-7, 7)]]}, {'$center': [c, R.choice([0, 1, 2, 5, math.sqrt(2), R.uniform(0, 60)])]},
              {'$polygon': [[R.randint(-7, 7), R.randint(-7, 7)] for _ in range(R.randint(3, 7))]}, {'$polygon': ring()[:-1]}):
        CASES.extend([q('pts', {'l': {'$geoWithin': f}}), q('pts', {'g': {'$geoWithin': f}}), q('shp', {'g': {'$geoWithin': f}})])
for s in [pg(box(0, 0, 2, 2)), pg(box(0, 0, 4, 4), box(1, 1, 2, 2)), pg([[-10, 80], [80, 80], [170, 80], [-100, 80], [-10, 80]]), pg([[170, -10], [-170, -10], [-170, 10], [170, 10], [170, -10]]),
          pg([[-180, 0], [0, 0], [0, 90], [-180, 0]]), pg([[0, 0], [90, 0], [0, 90], [0, 0]]), pg([[0, 0], [120, 0], [-120, 0], [0, 0]]), pg([[0, 1], [120, 1], [-120, 1], [0, 1]]), pg([[0, -1], [120, -1], [-120, -1], [0, -1]]),
          big([[0, 1], [120, 1], [-120, 1], [0, 1]]), big([[0, 1], [-120, 1], [120, 1], [0, 1]]), big(box(-6, -6, 6, 6)), big(box(-6, -6, 6, 6)[::-1]), big([[0, 0], [90, 0], [0, 90], [0, 0]]),
          pg([[1, 2], [1 + 1e-9, 2], [1, 2 + 1e-9], [1, 2]]), pg([[1, 2], [1 + 1e-6, 2], [1, 2 + 1e-6], [1, 2]]), {'type': 'MultiPolygon', 'coordinates': [[box(0, 0, 1, 1)], [box(1, 0, 2, 1)]]},
          coll(pg(box(0, 0, 1, 1)), pt([3, 3])), ln([[-6, 0], [6, 0]]), ln([[0, 0], [0, 6]]), ln([[0, 0], [180, 90]]), pt([1, 1]), pt([180, 0]), pt([-180, 0]), pt([7, 90]), {'type': 'MultiPoint', 'coordinates': [[1, 1], [2, 2]]},
          {'type': 'MultiLineString', 'coordinates': [[[0, 0], [5, 0]], [[0, 0], [0, 5]]]}]:
    every(s)

# ---- fields that hold something else, arguments, errors ----
wide = [{'$geometry': pg(box(-60, -60, 60, 60))}, {'$box': [[0, 0], [9, 9]]}, {'$center': [[1, 2], 3]}, {'$centerSphere': [[1, 2], 0.1]}, {'$polygon': [[0, 0], [9, 0], [9, 9], [0, 9]]}, {'$geometry': big(box(-60, -60, 60, 60))}]
for w in wide:
    for f in ('g', 'p.q', 'p', 'p.0.q', 'p.q.0', 'g.0', 'none'):
        CASES.append(q('odd', {f: {'$geoWithin': w}}))
        CASES.append(q('odd', {f: {'$not': {'$geoWithin': w}}}))
        CASES.append(q('odd', {f: {'$elemMatch': {'$geoWithin': w}}}))
        CASES.append(q('odd', {f: {'$geoIntersects': w}}))
CASES += [q('odd', {'p': {'$elemMatch': {'q': {'$geoWithin': wide[0]}}}}), q('odd', {'$or': [{'g': {'$geoWithin': wide[0]}}, {'p.q': {'$within': wide[1]}}]}), q('odd', {'$nor': [{'g': {'$within': wide[0]}}]})]
args = [5, None, 'x', [], {}, [1, 2], {'$box': 5}, {'$box': []}, {'$box': [[0, 0]]}, {'$box': [[0, 0], [1]]}, {'$box': [[0, 0], [1, 'a']]}, {'$box': [[0, 0], [1, 1], [2, 2]]}, {'$box': {'a': [0, 0], 'b': [1, 1]}}, {'$box': [[5, 5], [0, 0]]}, {'$box': [{'x': 0, 'y': 0}, {'x': 1, 'y': 1}]},
    {'$center': 5}, {'$center': [[0, 0]]}, {'$center': [[0, 0], -1]}, {'$center': [[0, 0], 'a']}, {'$center': [[0, 0], 1, 2]}, {'$center': [5, 1]}, {'$center': []}, {'$center': [[0, 0], float('inf')]}, {'$center': [[0, 0], float('nan')]}, {'$centerSphere': [[0, 0], -1]}, {'$centerSphere': [[200, 0], 1]}, {'$centerSphere': [[0, 100], 1]}, {'$centerSphere': [[0, 0]]},
    {'$centerSphere': [[0, 0], 5]}, {'$centerSphere': [[0, 0], 'x']}, {'$centerSphere': [pt([0, 0]), 1]}, {'$centerSphere': [[0, 0], 1, 2]}, {'$polygon': 5}, {'$polygon': []}, {'$polygon': [[0, 0], [1, 1]]}, {'$polygon': [[0, 0], [1, 1], 5]}, {'$polygon': {'a': [0, 0], 'b': [9, 0], 'c': [9, 9]}}, {'$polygon': [[0, 0], [1, 1], [2, 2]]},
    {'$foo': 1}, {'foo': 1}, {'$geometry': 5}, {'$geometry': {}}, {'$geometry': [1, 2]}, {'$geometry': {'x': 1, 'y': 2}}, {'$box': [[0, 0], [9, 9]], '$center': [[0, 0], 1]}, {'$uniqueDocs': True, '$box': [[0, 0], [9, 9]]}, {'$box': [[0, 0], [9, 9]], '$uniqueDocs': True}, {'$uniqueDocs': 1},
    {'type': 'Polygon', 'coordinates': [box(0, 0, 9, 9)]}, {'$maxDistance': 5}, {'$geometry': pg(box(0, 0, 9, 9)), '$maxDistance': 5}] + [{'$geometry': o} for o in odd if isinstance(o, dict)] + [{'$geometry': o} for o in [
    {'type': 'Foo', 'coordinates': [1, 2]}, {'type': 'Polygon'}, pg([]), pg([[0, 0], [1, 1], [0, 1]]), pg([[0, 0], [1, 0], [1, 1], [0, 200], [0, 0]]), pg(box(0, 0, 9, 9), [[1, 1], [2, 2], [1, 1]]), pg([[0, 0], [180, 0], [0, 10], [0, 0]]), ln([]), ln([[0, 0], [180, 0]]), ln([[0, 90], [0, -90]]), ln(5), {'type': 'Polygon', 'coordinates': 5}, {'type': 'Polygon', 'coordinates': [5]},
    {'type': 'Polygon', 'coordinates': [[5]]}, {'type': 'MultiPolygon', 'coordinates': []}, {'type': 'MultiPolygon', 'coordinates': [5]}, {'type': 'MultiLineString', 'coordinates': []}, {'type': 'MultiLineString', 'coordinates': [[[0, 0]]]}, {'type': 'MultiPoint', 'coordinates': [5]}, coll(5), coll({'type': 'Foo'}), coll(pg(box(0, 0, 9, 9))),
    dict(ln([[0, 0], [1, 1]]), crs={'type': 'name', 'properties': {'name': 'urn:x-mongodb:crs:strictwinding:EPSG:4326'}}), dict(pg(box(0, 0, 9, 9)), crs=5), dict(pg(box(0, 0, 9, 9)), crs={}), dict(pg(box(0, 0, 9, 9)), crs={'type': 'x'}), dict(pg(box(0, 0, 9, 9)), crs={'type': 'name', 'properties': {'name': 'urn:ogc:def:crs:OGC:1.3:CRS84'}}),
    big(box(0, 0, 9, 9)[:-1]), {'type': 'Polygon', 'coordinates': [box(0, 0, 9, 9), box(1, 1, 2, 2)], 'crs': {'type': 'name', 'properties': {'name': 'urn:x-mongodb:crs:strictwinding:EPSG:4326'}}}]]
for a in args:
    for op in ('$geoWithin', '$within', '$geoIntersects'): CASES.append(q('odd', {'g': {op: a}}))
w = wide[0]
CASES += [q('odd', f) for f in [{'g': {'$geoWithin': w, '$ne': 5}}, {'g': {'$ne': 5, '$geoWithin': w}}, {'g': {'$geoWithin': w, '$geoIntersects': w}}, {'$geoWithin': w}, {'g': {'$in': [{'$geoWithin': w}]}}, {'g': {'$all': [{'$geoWithin': w}]}}, {'g': {'$maxDistance': 5}}, {'g': {'$geometry': w}}, {'g': {'$box': [[0, 0], [1, 1]]}}, {'g': {'$uniqueDocs': 1}},
    {'$and': [{'g': {'$geoWithin': w}}, {'_id': {'$gt': 20}}]}, {'g': {'$geoWithin': w}, '_id': {'$lt': 20}}, {'g': {'$not': {'$geoIntersects': w, '$ne': 5}}}, {'$expr': {'$geoWithin': [1, 2]}}]]
CASES += [('odd', [{'$sort': {'_id': 1}}, {'$match': {'g': {'$geoWithin': w}}}, {'$project': {'_id': 1}}]), {'command': {'count': 'odd', 'query': {'g': {'$geoWithin': w}}}}, {'command': {'distinct': 'odd', 'key': '_id', 'query': {'g': {'$geoIntersects': w}}}}]

# ---- by distance; ties have no fixed order, so distances are compared on their own ----
def near(c, f, **o): return (c, dict({'find': f, 'batchSize': 100000, 'projection': {'_id': 1}}, **o))
def stage(c, *more, **o): return (c, [{'$geoNear': dict({'distanceField': 'd'}, **o)}] + list(more))
def full(c, p):
    def case(db): return list(db[c].aggregate(p))
    case.__name__ = f'{c} {p}'
    return case
def order(c, **o): return full(c, [{'$geoNear': dict({'distanceField': 'd'}, **o)}, {'$project': {'_id': 0, 'd': 1}}])
def found(c, **o): return full(c, [{'$geoNear': dict({'distanceField': 'd', 'includeLocs': 'at'}, **o)}, {'$sort': {'_id': 1}}, {'$project': {'d': 1, 'at': 1}}])
for r in range(ROUNDS // 2 + 1):
    x, y = R.choice(points + [[R.uniform(-180, 180), R.uniform(-89, 89)]] * 200)
    lo, hi = R.choice([0, 0, 1e4, 1e6]), R.choice([1e3, 1e5, 2e6, 1e7, 3e7])
    for c, k in (('ns', 'g'), ('ns', 'a.g'), ('nm', 'g')):
        CASES += [order(c, near=pt([x, y]), key=k, maxDistance=hi, minDistance=lo), found(c, near=pt([x, y]), key=k), order(c, near=[x, y], key=k, spherical=True, maxDistance=hi / 6378100)]
    CASES.append(near('ns', {'g': {'$near': {'$geometry': pt([x, y]), '$maxDistance': hi, '$minDistance': lo}}}, sort={'_id': 1}))
    if abs(x) < 180:
        f = [x, y]
        CASES += [order('flat', near=f, key='l', maxDistance=R.choice([1, 20, 500])), found('flat', near=f, key='m'), near('flat', {'l': {'$near': f, '$maxDistance': 10}}, sort={'_id': 1}), 
            near('flat', {'l': {'$nearSphere': [x / 2, y / 2], '$maxDistance': 0.2}}, sort={'_id': 1})] # MongoDB does not look across 180 degrees or a pole
P = pt([1.1, 2.3])
N = {'$near': {'$geometry': P}}
CASES += [near('ns', {'g': N}, limit=5), near('ns', {'g': N}, limit=3, skip=2), near('ns', {'g': N, 'k': 1}, limit=7), near('ns', {'k': 1, '$and': [{'g': N}]}, limit=7), near('ns', {'$or': [{'g': N}]}, limit=5), near('ns', {'g': {'$nearSphere': {'$geometry': P}}}, limit=5), near('ns', {'g': {'$nearSphere': [1.1, 2.3]}}, limit=5),
    near('ns', {'g': {'$nearSphere': [1.1, 2.3], '$maxDistance': 0.02}}), near('ns', {'g': {'$nearSphere': [1.1, 2.3, 0.02]}}), near('flat', {'l': {'$near': [1.1, 2.3]}}, limit=3), near('flat', {'l': {'$near': [1.1, 2.3, 1]}}), near('flat', {'l': {'$near': {'x': 1.1, 'y': 2.3}}}, limit=3), near('ns', {'g': N}, sort={'_id': -1}, limit=4),
    near('ns', {'g': N}, sort={'$natural': 1}), near('ns', {'g': N}, hint={'$natural': 1}), near('ns', {'g': N}, hint='k_1'), near('ns', {'g': N}, hint='g_2dsphere', limit=3), near('none', {'g': N}), near('empty', {'g': N}), near('missing', {'g': N}), near('ns', {'g': {'$near': [1, 2]}}), near('flat', {'l': N}), near('none', {'g': {'$near': [1, 1]}}),
    {'command': {'count': 'ns', 'query': {'g': {'$near': {'$geometry': P, '$maxDistance': 500000}}}}}, {'command': {'findAndModify': 'ns', 'query': {'g': N}, 'update': {'$set': {'z': 1}}, 'fields': {'_id': 1}}}, {'command': {'update': 'ns', 'updates': [{'q': {'g': N}, 'u': {'$set': {'zz': 1}}}]}}, near('ns', {'zz': 1}),
    {'command': {'distinct': 'ns', 'key': 'k', 'query': {'g': N}}}]
def refused(db, u, **o):
    try: return db.ns.update_one({'_id': 1}, u, **o).modified_count
    except Exception as e: return str(e.code) + e.details['errmsg']
bads = [{'$near': a} for a in [5, None, 'x', [], {}, [1], [1, 2, 3, 4], [1, 2, -1], [1, 2, 'x'], ['a', 1], {'x': 1}, {'$geometry': 5}, {'$geometry': {}}, {'$geometry': [1, 2]}, {'$geometry': {'x': 1, 'y': 2}}, {'$geometry': ln([[0, 0], [1, 1]])}, {'$geometry': pt([200, 0])}, {'$geometry': pt([1])}, {'$geometry': P, '$maxDistance': -1}, {'$geometry': P, '$maxDistance': 'x'},
    {'$geometry': P, '$minDistance': -1}, {'$geometry': P, '$minDistance': float('nan')}, {'$geometry': P, '$maxDistance': float('inf')}, {'$geometry': P, '$foo': 1}, {'$maxDistance': 1, '$geometry': P}, {'$maxDistance': 1}, P, pt([200, 0]), {'type': 'Point'}, {'$box': [[0, 0], [1, 1]]}]]
bads += [dict(N, **{'$maxDistance': 1}), dict({'$maxDistance': 1}, **N), {'$near': [1, 2], '$maxDistance': -1}, {'$near': [1, 2], '$maxDistance': 'x'}, {'$near': [1, 2], '$minDistance': -1}, {'$near': [1, 2], '$minDistance': 'x'}, {'$near': [1, 2], '$foo': 1}, {'$near': [1, 2], '$ne': 1}, {'$near': [1, 2], '$uniqueDocs': 1}, {'$near': [1, 2], '$near': [1, 2]},
    {'$nearSphere': [200, 0]}, {'$nearSphere': [1, 100]}, {'$geoNear': [1, 2]}, {'$geoNear': {'$geometry': P}}, {'$near': [500, 500]}]
CASES += [near(c, {f: b}, sort={'_id': 1}, limit=2) for b in bads for c, f in (('ns', 'g'), ('flat', 'l'))]
CASES += [near('ns', f) for f in [{'$or': [{'g': N}, {'k': 1}]}, {'$nor': [{'g': N}]}, {'g': {'$not': N}}, {'a': {'$elemMatch': {'g': N}}}, {'g': N, 'a.g': N}, {'g': {'$in': [N]}}, {'$near': [1, 2]}]]
CASES += [('ns', p) for p in [[{'$match': {'g': N}}], [{'$match': {'$or': [{'g': N}, {'k': 1}]}}], [{'$lookup': {'from': 'ns', 'as': 'x', 'pipeline': [{'$match': {'g': N}}]}}], [{'$facet': {'a': [{'$match': {'g': N}}]}}], [{'$geoNear': {'near': P, 'key': 'g', 'query': {'g': N}}}]]]
CASES += [lambda db: refused(db, {'$pull': {'a': {'g': N}}}), near('ns', {'_id': 1}, projection={'a': {'$elemMatch': {'g': N}}}), lambda db: refused(db, {'$set': {'a.$[i].z': 1}}, array_filters=[{'i.g': N}]),
    {'command': {'createIndexes': 'none', 'indexes': [{'key': {'q': 1}, 'name': 'q', 'partialFilterExpression': {'g': N}}]}}]

# ---- $geoNear ----
some = {'$limit': 4}
CASES += [stage('ns', some, **dict({'near': P, 'key': 'g'}, **o)) for o in [{}, {'spherical': True}, {'spherical': False}, {'distanceMultiplier': 0.001}, {'distanceMultiplier': 0}, {'includeLocs': 'at.x'}, {'includeLocs': 'd'}, {'distanceField': 'a.b'}, {'distanceField': 'k'}, {'distanceField': 'k.z'}, {'distanceField': 'g.d'}, {'distanceField': '_id'}, {'query': {'k': 2}}, {'query': {'g': {'$geoWithin': w}}},
    {'minDistance': 3e5}, {'maxDistance': 3e5}, {'maxDistance': {'$multiply': [3, 1e5]}}, {'uniqueDocs': 1}, {'spherical': 'x'}, {'spherical': None}, {'limit': 1}, {'num': 1}, {'start': 1}, {'foo': 1}, {'query': 5}, {'query': {'$foo': 1}}, {'distanceMultiplier': 'x'}, {'distanceMultiplier': -1}, {'maxDistance': 'x'}, {'maxDistance': -1}, {'minDistance': 'x'}, {'minDistance': -1},
    {'maxDistance': '$k'}, {'minDistance': '$k'}, {'distanceField': 5}, {'distanceField': ''}, {'distanceField': '$d'}, {'distanceField': 'd.'}, {'includeLocs': 5}, {'includeLocs': ''}, {'key': 5}, {'key': ''}, {'key': '$g'}, {'key': 'k'}]]
CASES += [('ns', [{'$geoNear': a}]) for a in [5, None, [], {}, {'near': 5, 'key': 'g'}, {'near': '$g', 'key': 'g'}, {'near': 'x', 'key': 'g'}, {'near': {}, 'key': 'g'}, {'near': [], 'key': 'g'}, {'near': [1], 'key': 'g'}, {'near': [1, 2], 'key': 'g'}, {'near': [1, 2]}, {'near': P}, {'near': pt([200, 0]), 'key': 'g'}, {'near': ln([[0, 0], [1, 1]]), 'key': 'g'}, {'near': [200, 0], 'key': 'g', 'spherical': True}, {'distanceField': 'd'}]]
CASES += [stage('ns', some, near={'$literal': P}, key='g'), stage('nm', {'$limit': 1}, {'$project': {'d': 1, '_id': 0}}, near=P), stage('flat', some, near=[1, 2]), stage('none', near=P), stage('two', near=[1, 2]), stage('none', near=P, key='g'), stage('missing', near=P), stage('empty', near=P), stage('flat', some, near=[1.1, 2.3, 0.5], key='l'), stage('flat', some, near=[1.1, 2.3], key='l', spherical=True), stage('flat', some, near=P, key='l'),
    ('ns', [some, {'$geoNear': {'near': P, 'key': 'g'}}]), ('ns', [{'$match': {}}, {'$geoNear': {'near': P, 'key': 'g'}}, some]), ('ns', [{'$match': {'k': 1}}, {'$geoNear': {'near': P, 'key': 'g'}}, some]), ('ns', [{'$facet': {'a': [{'$geoNear': {'near': P, 'key': 'g'}}]}}]), stage('ns', {'$match': {'k': 1}}, some, near=P, key='g'), stage('ns', {'$sort': {'d': -1, '_id': 1}}, some, near=P, key='g'),
    stage('ns', {'$skip': 3}, some, near=P, key='g'), stage('ns', {'$count': 'n'}, near=P, key='g'), stage('ns', {'$group': {'_id': '$k', 'n': {'$sum': 1}, 'd': {'$min': '$d'}}}, {'$sort': {'_id': 1}}, near=P, key='g'), stage('ns', {'$match': {'d': {'$lt': 3e5}}}, {'$sort': {'_id': 1}}, near=P, key='g'),
    ('none', [{'$lookup': {'from': 'ns', 'as': 'x', 'let': {'p': '$g'}, 'pipeline': [{'$geoNear': {'near': '$$p', 'key': 'g', 'spherical': True, 'distanceField': 'd', 'maxDistance': 0.1}}, some]}}]), ('none', [{'$lookup': {'from': 'ns', 'as': 'x', 'pipeline': [{'$geoNear': {'near': P, 'key': 'g', 'distanceField': 'd'}}, some]}}]),
    ('two', [{'$unionWith': {'coll': 'ns', 'pipeline': [{'$geoNear': {'near': P, 'key': 'g', 'distanceField': 'd'}}, some]}}]), ('two', [{'$lookup': {'from': 'ns', 'as': 'x', 'localField': '_id', 'foreignField': 'k', 'pipeline': [{'$geoNear': {'near': P, 'key': 'g', 'distanceField': 'd'}}, some]}}])]

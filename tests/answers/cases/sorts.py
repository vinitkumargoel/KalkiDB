"""Orders by items that arrays give by their place, and finds with an index on them."""
import random
R = random.Random(9)
def val(n): return R.choice([1, 2, None, 'x', [], [1], [2, 1]] + ([[val(n - 1) for _ in range(R.randrange(3))], {'b': val(n - 1)}] * 3 if n else []))
DOCS = [{'_id': i, 'a': val(3), 'c': i % 3} for i in range(150)]
def index(d):
    for k in ('a.0', 'a.0.b', 'a.b.0', 'a.0.0'): d.i.create_index([(k, 1), ('_id', 1)])
DATA = {'c': DOCS, 'i': DOCS}
SETUP = index
KEYS = ('a.0', 'a.0.b', 'a.b.0', 'a.0.0')
CASES = [(c, [{'$sort': {k: s, '_id': 1}}, {'$project': {'_id': 1}}]) for c in ('c', 'i') for k in KEYS for s in (1, -1)]
CASES += [(c, {'find': {k: v}, 'sort': {'_id': 1}, 'projection': {'_id': 1}, 'batchSize': 500}) for c in ('c', 'i') for k in KEYS for v in (1, 'x', [1], [2, 1], [], None, {'$gt': 1}, {'$gte': [1]}, {'$in': [1, [1]]}, {'$exists': True}, {'$type': 'array'}, {'b': 1}, {'$elemMatch': {'$gt': 0}}, {'$size': 1}, {'$ne': 1})]
CASES += [[{"$sort": s}] for r in [{'$meta': 'randVal'}] for s in ({'x': r}, {'x': r, '_id': -1}, {'c': 1, 'x': r, '_id': -1})]

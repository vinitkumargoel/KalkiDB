"""$graphLookup: links of every type, through an index and without, depth, limits, and arguments that are refused."""
from bson import Decimal128 as Dec, Int64 as L
import random
R = random.Random(3)
G = [{'_id': 1, 'n': 'a', 'to': 'b', 'w': 1}, {'_id': 2, 'n': 'b', 'to': ['c', 'd'], 'w': 1}, {'_id': 3, 'n': 'c', 'to': 'a'}, {'_id': 4, 'n': ['d', 'x'], 'to': None, 'w': 1}, {'_id': 5, 'n': None}, {'_id': 6, 'to': 'zz'}, {'_id': 7, 'n': 1, 'to': [{'q': 1}]}, {'_id': 8, 'n': {'q': 1}, 'to': 1.0}, {'_id': 9, 'n': 'e', 'to': [['a'], 'b']}, {'_id': 10, 'n': L(1), 'to': []}, {'_id': 11, 'n': [], 'to': {'q': 'a'}}, {'_id': 12, 'n': Dec('1.0')}, {'_id': 13, 'n': [['a']]}, {'_id': 14, 'n': [1, 'a']}]
TREE = [{'_id': i, 'up': i // 2, 'more': [R.randrange(300) for _ in range(R.randrange(3))], 'w': i % 3} for i in range(1, 300)]
def index(d):
    for c in ('gi', 'treei'):
        d[c].create_index('n'); d[c].create_index('up'); d[c].create_index([('w', 1)])
    d.gs.create_index('n', sparse=True)
    d.gp.create_index('n', partialFilterExpression={'w': 1})
DATA = {'g': G, 'gi': G, 'gs': G, 'gp': G, 'tree': TREE, 'treei': TREE, 'one': [{'_id': 1, 's': 2, 'r': {'z': 1}}], 'e': []}
SETUP = index
def walk(on='g', id=None, frm=None, **k):
    s = {'from': frm or on, 'startWith': '$to', 'connectFromField': 'to', 'connectToField': 'n', 'as': 'r', **k}
    into = s['as'] if isinstance(s['as'], str) and s['as'] and '$' not in s['as'] else 'r'
    return (on, ([{'$match': {'_id': id}}] if id else [{'$sort': {'_id': 1}}]) + [{'$graphLookup': {a: b for a, b in s.items() if b != 'GONE'}}, {'$set': {into: {'$sortArray': {'input': '$' + into, 'sortBy': {'_id': 1}}}}}])
CASES = [walk(on, **k) for on in ('g', 'gi', 'gs', 'gp') for k in ({}, {'depthField': 'd'}, {'depthField': 'x.y', 'maxDepth': 1}, {'maxDepth': 0}, {'maxDepth': L(1), 'depthField': 'n'}, {'startWith': None}, {'startWith': []}, {'startWith': ['a', None]}, {'startWith': [['a']]}, {'startWith': [[]]}, {'startWith': {'$literal': [['d', 'x']]}}, {'startWith': '$none'}, {'startWith': 1}, {'restrictSearchWithMatch': {'w': 1}}, {'restrictSearchWithMatch': {'$expr': {'$lt': ['$_id', 4]}}}, {'connectFromField': 'to.q'}, {'connectFromField': 'to.0', 'startWith': 'b'}, {'connectToField': '_id', 'connectFromField': '_id', 'startWith': '$_id'}, {'connectToField': 'n.q', 'startWith': 1}, {'connectToField': 'n.0', 'startWith': 'd'}, {'startWith': {'q': 1}}, {'startWith': {'$divide': [1, {'$subtract': ['$_id', 3]}]}})]
CASES += [walk('g', 1, **k) for k in ({'from': 'nothing'}, {'from': 'e'}, {'as': '_id'}, {'as': 'n.z'}, {'as': 'n'}, {'restrictSearchWithMatch': {}}, {'maxDepth': 1.0, 'depthField': 'd'}, {'maxDepth': Dec('2'), 'depthField': 'd'})]
CASES += [walk(t, i, **{'startWith': '$up', 'connectFromField': f, 'connectToField': '_id', 'depthField': 'd', **k}) for t in ('tree', 'treei') for i in (1, 77, 250) for f in ('up', 'more') for k in ({}, {'maxDepth': 3}, {'restrictSearchWithMatch': {'w': {'$ne': 1}}})]
CASES += [walk(t, i, startWith='$_id', connectFromField='_id', connectToField='up', depthField='d') for t in ('tree', 'treei') for i in (1, 77, 5)]
CASES += [('one', [{'$graphLookup': {'from': t, 'startWith': '$s', 'connectFromField': '_id', 'connectToField': 'up', 'as': 'r'}}, x, {'$count': 'n'}]) for t in ('tree', 'treei') for x in ({'$unwind': '$r'}, {'$match': {'r._id': 9}}, {'$match': {'_id': 1}})]
CASES += [('one', [{'$lookup': {'from': 'tree', 'let': {'s': '$s'}, 'pipeline': [{'$match': {'_id': {'$lt': 4}}}, {'$graphLookup': {'from': 'tree', 'startWith': '$$s', 'connectFromField': 'up', 'connectToField': '_id', 'as': 'r', 'restrictSearchWithMatch': {'$expr': {'$gte': ['$_id', '$$s']}}}}], 'as': 'j'}}])]
CASES += [('one', [{'$facet': {'a': [{'$graphLookup': {'from': 'tree', 'startWith': '$s', 'connectFromField': 'up', 'connectToField': '_id', 'as': 'r', 'maxDepth': 0}}]}}])]
ODD = (None, 5, '', '$x', 'a.', '.a', 'a..b', 'a\0b', [], {}, True)
CASES += [walk('g', 1, **{f: x}) for f in ('from', 'connectFromField', 'connectToField', 'as', 'depthField', 'restrictSearchWithMatch', 'maxDepth', 'zz') for x in ODD]
CASES += [walk('g', 1, **{f: 'GONE'}) for f in ('from', 'startWith', 'connectFromField', 'connectToField', 'as')]
CASES += [walk('g', 1, maxDepth=x) for x in (-1, -0.5, 2.5, float('nan'), float('inf'), 1e30, Dec('1.5'), Dec('-1'), Dec('NaN'), 2**62, -0.0)]
CASES += [walk('g', 1, startWith=x) for x in ('$$nope', {'$nope': 1}, '$', '$a..b')]
CASES += [walk('g', 1, restrictSearchWithMatch=x) for x in ({'$nope': 1}, {'a': {'$nope': 1}}, {'loc': {'$near': [1, 1]}}, {'$expr': '$$nope'}, {'$where': '1'}, {'$text': {'$search': 'a'}}, {'a': {'$in': 5}})]
CASES += [('g', [{'$graphLookup': x}]) for x in (None, 5, 'a', [], {}, {'a': 1}, {'a': 1, 'from': 'g'}, {'from': 5, 'a': 1})]

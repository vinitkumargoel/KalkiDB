"""$bucketAuto: sizes of buckets, equal values, values of every type, and every granularity on many numbers."""
import datetime, random
from bson import Int64 as L, Decimal128 as Dec, ObjectId
R = random.Random(7)
MIX = [1, 2.5, L(3), Dec('4.5'), 'a', 'b', None, True, False, [1], [], {}, {'a': 1}, datetime.datetime(2024, 1, 1), float('inf'), float('nan'), ObjectId('5' * 24), 1, 1.0, Dec('1')]
NUM = [0, 0, 1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 0.5, 0.25, 0.1, 0.07, 99.9, 100, 1000, 1e6, 12345678, 1e-5, 9.99, 10, 16, 63, 64, 1024]
wide = [round(10 ** R.uniform(-4, 7), R.choice([0, 1, 3, 6])) for _ in range(300)]
DATA = {'n': [{'_id': i, 'x': x, 'g': i % 3} for i, x in enumerate(NUM)], 'm': [{'_id': i, 'x': x} for i, x in enumerate(MIX)] + [{'_id': 99}], 'w': [{'_id': i, 'x': x, 'd': Dec(repr(x)), 'i': int(x), 'l': L(int(x))} for i, x in enumerate(wide)], 'neg': [{'_id': 1, 'x': -1}, {'_id': 2, 'x': 5}], 'z': [{'_id': i, 'x': x} for i, x in enumerate([0, 0, 0, 0, 7, 8, 9])], 'z2': [{'_id': i, 'x': x} for i, x in enumerate([0, 0, 0.0, L(0), Dec('0')])], 'e': []}
G = ['R5', 'R10', 'R20', 'R40', 'R80', '1-2-5', 'E6', 'E12', 'E24', 'E48', 'E96', 'E192', 'POWERSOF2']
ba = lambda **k: [{'$sort': {'_id': 1}}, {'$bucketAuto': {'groupBy': '$x', **k}}]
CASES = [(c, ba(buckets=b)) for c in ('n', 'm', 'w', 'neg', 'z', 'z2', 'e', 'nothing') for b in (1, 2, 3, 4, 7, 10, 28, 100, 2**31 - 1)]
CASES += [(c, ba(buckets=b, granularity=g)) for c in ('n', 'm', 'neg', 'z', 'z2', 'e') for b in (1, 3, 7, 50) for g in G]
CASES += [('w', ba(buckets=b, granularity=g, groupBy='$' + f)) for f in 'xdil' for b in (5, 300) for g in G]
CASES += [('n', ba(buckets=4, output=o)) for o in ({}, {'a': {'$push': '$_id'}}, {'a': {'$first': '$$ROOT'}, 'n': {'$sum': '$g'}}, {'a': {'$push': '$$NOW'}} and {'c': {'$count': {}}}, {'a.b': {'$sum': 1}}, {'$a': {'$sum': 1}}, {'_id': {'$sum': 1}}, {'a': {'$addToSet': '$g'}} and {'a': {'$max': '$g'}, 'b': {'$avg': '$x'}}, {'min': {'$min': '$x'}})]
CASES += [('n', [{'$bucketAuto': b}]) for b in ({'groupBy': '$x', 'buckets': L(2)}, {'groupBy': '$x', 'buckets': 2.0}, {'groupBy': '$x', 'buckets': Dec('2')}, {'groupBy': '$x', 'buckets': 2**31}, {'groupBy': '$x', 'buckets': -1}, {'groupBy': '$x', 'buckets': float('nan')}, {'groupBy': 'x', 'buckets': 2}, {'groupBy': 5, 'buckets': 2}, {'groupBy': {'a': '$x'}, 'buckets': 2}, {'groupBy': {}, 'buckets': 2}, {'groupBy': {'$mod': ['$_id', 4]}, 'buckets': 2}, {'groupBy': {'$literal': 1}, 'buckets': 2}, {'groupBy': '$nope', 'buckets': 2}, {'groupBy': '$', 'buckets': 2}, {'groupBy': '$x', 'buckets': 2, 'output': 5}, {'groupBy': '$x', 'buckets': 2, 'x': 1}, {}, 5)]
CASES += [('n', [{'$facet': {'a': [{'$bucketAuto': {'groupBy': '$x', 'buckets': 3}}], 'b': [{'$bucketAuto': {'groupBy': '$g', 'buckets': 2}}]}}]), ('n', [{'$bucketAuto': {'groupBy': '$x', 'buckets': 9}}, {'$limit': 2}]), ('n', [{'$bucketAuto': {'groupBy': '$x', 'buckets': 9}}, {'$count': 'n'}])]

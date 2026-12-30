"""What $meta tells behind every stage: each source of a score, a distance or details, with each stage behind it, read in each place that can.

Whoever adds a stage adds it to MID. In a few cases MongoDB contradicts itself, and those are not here: a $redact that is the only one to ask
for the score of a text gets none there, nor does any stage behind a $redact, and some sorts by a text score fail with '$computed0'."""
import itertools
WORDS = ['apple pear plum fig', 'apple apple apple', 'apple apple pear', 'pear']
def docs(first): return [{'_id': first + i, 't': t, 'n': n, 'k': 'ab'[i % 2], 'o': {'x': i}, 'l': list(range(i % 3)), 'loc': {'type': 'Point', 'coordinates': [i + 1, 0]}} for i, (t, n) in enumerate(zip(WORDS, (0, 5, 10, 9)))]
DATA = {'p': docs(1), 'u': docs(11), 'q': [{'_id': 1, 'r': 1}, {'_id': 2, 'r': 2}]}
def SETUP(db):
    for c in 'pu':
        db[c].create_index([('t', 'text')])
        db[c].create_index([('loc', '2dsphere')])
M = {k: {'$meta': v} for k, v in (('T', 'textScore'), ('G', 'geoNearDistance'), ('S', 'score'), ('D', 'scoreDetails'))}
T, S = M['T'], M['S']
TEXT, NEAR = [{'$match': {'$text': {'$search': 'apple'}}}], [{'$geoNear': {'near': {'type': 'Point', 'coordinates': [0, 0]}, 'key': 'loc'}}]
def score(of='$n', scale='none', **k): return [{'$score': {'score': of, 'normalization': scale, **k}}]
def rank(*p, **k): return [{'$rankFusion': {'input': {'pipelines': {f'p{i}': x for i, x in enumerate(p)}}, **k}}]
def fuse(*p, scale='none', **k): return [{'$scoreFusion': {'input': {'pipelines': {f'p{i}': x for i, x in enumerate(p)}, 'normalization': scale}, **k}}]
DETAILS, BEST, FAR = {'scoreDetails': True}, [{'$sort': {'s': T}}], [{'$sort': {'s': M['G']}}]
SOURCES = {'text': TEXT, 'near': NEAR, 'score': score(), 'details': score(**DETAILS), 'text+score': TEXT + score(**DETAILS), 'near+score': NEAR + score(), 'text+score of all': TEXT + score(scale='minMaxScaler'), 'text sorted': TEXT + [{'$sort': {'n': 1}}], 'rank': rank([{'$sort': {'n': -1}}]),
           'rank of text': rank(TEXT + BEST, [{'$sort': {'n': 1}}], **DETAILS), 'rank of near': rank(NEAR, TEXT + [{'$sort': {'n': 1}}], **DETAILS), 'fused text': fuse(TEXT, score(**DETAILS), **DETAILS), 'fused score of text': fuse(TEXT + score(T), **DETAILS), 'nothing': []}
def union(p, c='u'): return [{'$unionWith': {'coll': c, 'pipeline': p}}]
def densify(b, **k): return [{'$densify': {'field': 'n', 'range': {'step': 4, 'bounds': b}, **k}}]
MID = {'': [], 'match': [{'$match': {'n': {'$gt': 0}}}], 'set': [{'$set': {'z': 1}}], 'project': [{'$project': {'n': 1, 'k': 1, 'l': 1}}], 'unset': [{'$unset': 'k'}], 'unwind': [{'$unwind': '$l'}], 'root': [{'$replaceRoot': {'newRoot': {'_id': '$_id', 'n': '$n'}}}], 'root of a field': [{'$replaceWith': {'_id': '$o.x'}}],
       'sort': [{'$sort': {'n': 1}}], 'limit': [{'$sort': {'_id': 1}}, {'$limit': 2}], 'skip': [{'$sort': {'_id': 1}}, {'$skip': 1}], 'lookup': [{'$lookup': {'from': 'q', 'pipeline': [], 'as': 'j'}}], 'lookup, unwind': [{'$lookup': {'from': 'q', 'pipeline': [{'$limit': 1}], 'as': 'j'}}, {'$unwind': '$j'}], 'graph': [{'$graphLookup': {'from': 'q', 'startWith': '$_id', 'connectFromField': 'r', 'connectToField': 'r', 'as': 'g'}}],
       'lookup of text': [{'$lookup': {'from': 'u', 'pipeline': [{'$match': {'$text': {'$search': 'pear'}}}, {'$group': {'_id': '$k'}}, {'$set': {'s': T}}, {'$sort': {'_id': 1}}], 'as': 'j'}}],
       'windows': [{'$setWindowFields': {'partitionBy': '$k', 'sortBy': {'n': 1}, 'output': {'w': {'$rank': {}}}}}], 'fill': [{'$fill': {'output': {'z': {'value': 0}}}}], 'fill by method': [{'$fill': {'sortBy': {'n': 1}, 'output': {'z': {'method': 'locf'}}}}],
       'densify': densify([0, 12]), 'densify parts': densify([0, 12], partitionByFields=['k']), 'densify all': densify('full'), 'sample': [{'$sample': {'size': 10}}], 'score': score({'$add': ['$n', 100]}), 'score of all': score('$n', 'minMaxScaler'),
       'union': union([{'$match': {'_id': 14}}]), 'union of none': union([{'$match': {'_id': 99}}]), 'union of text': union([{'$match': {'$text': {'$search': 'pear'}}}]), 'union of text, sorted': union([{'$match': {'$text': {'$search': 'pear'}}}]) + [{'$sort': {'_id': 1}}], 'union of near': union(NEAR), 'union of scores': union(score()), 'union of a rank': union(rank(TEXT + BEST)), 'union of groups': union(TEXT + [{'$group': {'_id': 77}}]), 'union, set': union([]) + [{'$set': {'z': 1}}], 'union, sort': union([]) + [{'$sort': {'n': -1, '_id': 1}}], 'union, unwind': union([]) + [{'$unwind': '$l'}],
       'union, fill': union([]) + [{'$fill': {'output': {'z': {'value': 0}}}}], 'union, limit': union([]) + [{'$limit': 20}], 'unions': union([{'$match': {'$text': {'$search': 'pear'}}}]) + union([], 'q'), 'union in a union': union(union(TEXT)), 'union in a text': union(TEXT + union([], 'q')),
       'group': [{'$group': {'_id': '$k', 'n': {'$max': '$n'}}}], 'buckets': [{'$bucketAuto': {'groupBy': '$n', 'buckets': 2}}], 'bucket': [{'$bucket': {'groupBy': '$n', 'boundaries': [0, 6, 20]}}], 'by count': [{'$sortByCount': '$k'}], 'count': [{'$count': '_id'}], 'facet': [{'$facet': {'_id': [{'$count': 'n'}]}}]}
END = [{'$sort': {'_id': 1, 'n': 1, 'j': 1}}]
def reads(m):
    return {'project': [{'$project': {'n': 1, 'm': m}}] + END, 'set': [{'$set': {'m': m}}, {'$project': {'n': 1, 'm': 1}}] + END, 'group': [{'$group': {'_id': None, 'c': {'$sum': 1}, 'm': {'$max': m}}}], 'score': score({'$ifNull': [m, 7]}) + [{'$project': {'n': 1, 's': S}}] + END, 'match': [{'$match': {'$expr': {'$gt': [m, 1]}}}],
            'windows': [{'$setWindowFields': {'sortBy': {'_id': 1, 'n': 1}, 'output': {'m': {'$max': m}}}}, {'$project': {'m': 1}}] + END, 'buckets': [{'$bucketAuto': {'groupBy': '$n', 'buckets': 2, 'output': {'m': {'$max': m}}}}], 'lookup': [{'$lookup': {'from': 'q', 'let': {'m': m}, 'pipeline': [{'$project': {'m': '$$m'}}, {'$sort': {'_id': 1}}], 'as': 'j'}}, {'$project': {'j': 1}}] + END, 'facet': [{'$facet': {'f': [{'$project': {'n': 1, 'm': m}}] + END}}],
            'redact': [{'$set': {'m': m}}, {'$redact': {'$cond': [{'$gt': [m, 1]}, '$$KEEP', '$$PRUNE']}}, {'$project': {'n': 1}}] + END}
CASES = [a + b + r for (n, a), (_, b), m in itertools.product(SOURCES.items(), MID.items(), M.values()) for r in reads(m).values()]
# an order by them, where the score is not that of a text before another sort
CASES += [a + b + [{'$sort': {'m': m, 'n': 1, '_id': 1}}, {'$project': {'n': 1}}] for (n, a), (w, b), m in itertools.product(SOURCES.items(), MID.items(), (M['G'], S)) if 'text' not in n and 'j' not in str(b)]
# what a $redact sees that no other stage asks for: all but the score of a text
CASES += [SOURCES[n] + b + [{'$redact': {'$cond': [{'$gt': [m, 1]}, '$$KEEP', '$$PRUNE']}}, {'$project': {'n': 1}}] + END for n in ('near', 'score', 'details', 'near+score', 'nothing') for (w, b), m in itertools.product(MID.items(), M.values()) if 'text' not in w and 'near' not in w]
# the pipelines of $rankFusion and $scoreFusion
SHOW = [{'$project': {'s': S, 'd': M['D']}}] + END
PARTS = {'text': TEXT, 'best': TEXT + BEST, 'best one': TEXT + BEST + [{'$limit': 1}], 'best but one': TEXT + BEST + [{'$skip': 1}], 'best of some': TEXT + [{'$match': {'n': {'$lt': 9}}}] + BEST, 'by n': TEXT + [{'$sort': {'n': 1}}], 'near': NEAR, 'far': NEAR + FAR, 'far one': NEAR + FAR + [{'$limit': 1}], 'n': [{'$sort': {'n': -1}}], 'score': score(), 'score of text': TEXT + score(T), 'score of text, details': TEXT + score(T, 'sigmoid', **DETAILS), 'best score': TEXT + score() + [{'$sort': {'s': S}}, {'$limit': 1}], 'late': [{'$match': {'n': 5}}] + TEXT, 'score of near': NEAR + score(M['G']), 'near with a field': [{'$geoNear': {**NEAR[0]['$geoNear'], 'distanceField': 'd'}}] + score('$d')}
CASES += [f(PARTS[a], *([PARTS[b]] if b else []), **DETAILS) + SHOW for f in (rank, fuse) for a in PARTS for b in (None, *PARTS)]
CASES += [fuse(PARTS[a], PARTS['score'], scale=s, **DETAILS) + SHOW for a in PARTS for s in ('sigmoid', 'minMaxScaler')] + [rank(PARTS[a]) + [{'$project': {'s': S}}] + END for a in PARTS]
CASES += [[{'$limit': 1}, {'$lookup': {'from': 'u', 'pipeline': f + [{'$set': {'s': S}}, {'$project': {'s': 1}}] + END, 'as': 'j'}}] for f in (rank(PARTS['best']), fuse(TEXT), TEXT)]
# a $unionWith that a $limit has no need of may fail
CASES += [TEXT + [{'$sort': {'_id': 1}}] + union([]) + [{'$project': {'n': 1, 's': T}}, {'$limit': n}] for n in (1, 2, 3, 4)]

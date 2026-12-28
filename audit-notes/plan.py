#!/usr/bin/env python3
"""Makes LANES.md: which lane owns which file, and what each has to do. Every file has exactly one owner."""
import json,glob,collections,subprocess,fnmatch
F={d['id']:d for d in json.load(open('audit-notes/all.json'))};V={}
for f in glob.glob('audit-notes/verdicts/*.jsonl'):
    for l in open(f): d=json.loads(l);V[d['id']]=d
L={
'commands':('cmd net web embed lock work main pool c turns baton crew unread spare waits mcp agents tls changes tools',),
'admin':('admin upkeep users rights auth check shape options params server status recent seen failpoint fail guard session info analyze bulk redact expire part own pack',),
'storage':('store store/* log log/* mvcc ids btree replay index spec geokeys rebuild saved backup restore',),
'queries':('exec plan query distinct optimize explain graph join agg stage groups held runs out merge mapreduce geonear project meta update expr many each logic acc acc_parse sum percentile whole window window_parse fusion densify bucket_auto round slide slots date sorting heap search',),
'values':('js js_* dec dec_math convert convert_bin convert_ops show string date_* zone arith arrays sets objects ejson json_text pattern quad quad_fn calculus hyperbolic num text text/* stem stem/* geo vector regex unicode collation compress hash schema digest bson err ops',),
'cluster':('cluster balance route moving shard mesh router across afar flow prepare',),
'replication':('repl member pull config peer oplog txn follow news apply gate state',),
}
def lane(f):
    if f.startswith('src/web/') or f.startswith(('packages/','tools/','library/','.github/','docker')) or f.endswith(('.txt','LICENSE')) and not f.startswith('tests/') or f in('.dockerignore','.gitignore','Cargo.lock','Dockerfile','rustfmt.toml','Cargo.toml','README.md','DESIGN.md','build.rs'): return 'packages'
    if f.startswith('tests/bugs/'): return 'each lane its own files'
    if f.startswith(('tests/','docs/')): return 'tests'
    n=f.removeprefix('src/').rsplit('.',1)[0]
    m=[k for k,(p,) in L.items() if n in p.split()] or [k for k,(p,) in L.items() if any('*' in x and fnmatch.fnmatch(n,x) for x in p.split())]
    return m[0] if len(m)==1 else '?'+str(m)
SKIP={ # id: why it isn't done
**{i:'the owner has to supply the runner or have the files removed' for i in 'tc1-1 t-cases2-1 tc1-2 tc1-3 tc1-4 tc1-5 tc1-7'.split()},
'tpw1-6':'changes what callers get; for a release of its own','a06-11':'log lines stay as operators know them','tpw1-11':'versions of the packages stay as they are'}
if __name__=='__main__':
    files=subprocess.check_output(['git','ls-files'],text=True).split('\n')
    own={f:lane(f) for f in files if f and not f.startswith('audit-notes')}
    bad=[f for f,l in own.items() if l.startswith('?')]; assert not bad,bad
    todo=collections.defaultdict(dict); done=set()
    for i,v in V.items():
        if v['verdict']=='rejected' or v['worth']=='no' or i in SKIP: continue
        fs=sorted({x.split(':')[0] for x in v['files']})
        for f in fs: todo[lane(f)].setdefault(i,[]).append(f)
        done.add(i)
    o=['# Lanes\n','A finding that touches files of several lanes is done by each lane in its own files. The lane named first in "at" writes the test.\n']
    for k in [*L,'tests','packages']:
        fs=[f for f,l in own.items() if l==k and f.startswith('src/') and f.endswith('.rs')]
        o.append(f'\n## {k}\n\nOwns: '+(' '.join(f.removeprefix("src/") for f in fs) if k in L else 'tests/ except tests/bugs/, and docs/' if k=='tests' else 'packages/ library/ tools/ .github/ docker/ src/web/ build.rs Cargo.toml README.md')+'\n')
        for i,f in sorted(todo[k].items(),key=lambda t:(['high','medium','low'].index(V[t[0]]['sev']),t[0])):
            o.append(f"- **{i}** {F[i]['q'][:2]} {V[i]['sev']}: {F[i]['title']} ({', '.join(x.removeprefix('src/') for x in f)})")
    x=[k for k in todo if k not in [*L,'tests','packages']]
    o.append('\n## Not done\n'); o+=[f'- {i}: {w}' for i,w in SKIP.items()]
    open('audit-notes/LANES.md','w').write('\n'.join(o)+'\n')
    print({k:len(v) for k,v in todo.items()},x,len(done))

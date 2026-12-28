#!/usr/bin/env python3
"""Splits the files of /tmp/map/files (lines bytes path) into reading areas; every file must land in exactly one."""
import re,sys,json
files={l.split()[2]:(int(l.split()[0]),int(l.split()[1])) for l in open('/tmp/map/files')}
A={
'a01-commands':'cmd',
'a02-store':'store store/repair rebuild saved',
'a03-log':'log log/salvage log/shrink ids mvcc btree',
'a04-exec-plan':'exec plan',
'a05-query-index':'query index spec prepare distinct optimize sorting heap',
'a06-admin':'admin upkeep options',
'a07-cluster':'cluster balance route moving shard mesh',
'a08-router':'router across afar guard flow',
'a09-repl':'repl member pull replay config peer oplog',
'a10-follow-txn':'follow txn news apply restore backup session gate',
'a11-net':'net web tls work unread spare waits turns baton crew lock',
'a12-server':'main server state status seen recent params info own pack embed c fail failpoint expire part',
'a13-users':'users rights auth check shape hash redact digest analyze bulk err',
'a14-agg':'agg stage groups held runs join graph merge out',
'a15-agg-more':'fusion geonear mapreduce densify bucket_auto round window window_parse slide slots explain meta',
'a16-geo-text':'geo geokeys text text/tests text/unicode search stem stem/compile stem/english vector',
'a17-expr':'expr ops acc acc_parse sum percentile whole project update many each logic num',
'a18-values':'bson dec dec_math quad quad_fn calculus hyperbolic arith convert convert_bin convert_ops',
'a19-dates-strings':'date date_format date_grammar date_ops date_slots date_text zone string arrays sets objects ejson json_text show pattern',
'a20-js1':'js js_use js_lex js_parse js_tree js_comp js_expr js_num js_ops',
'a21-js2':'js_vm js_run js_lib js_array js_prim js_text js_types',
'a22-regex-coll':'regex collation unicode compress schema',
}
out={k:[f'src/{x}.rs' for x in v.split()] for k,v in A.items()}
used={f for v in out.values() for f in v}
assert not used-set(files),used-set(files)
rest=[f for f in files if f not in used]
assert not [f for f in rest if re.match(r'src/.*\.rs$',f)],[f for f in rest if re.match(r'src/.*\.rs$',f)]
g={'t-pkg-web-ci':lambda f:not f.startswith('tests/'),'t-harness':lambda f:f.startswith('tests/harness'),'t-cases':lambda f:f.startswith('tests/cases'),
't-sets':lambda f:re.match('tests/(chaos|security|drivers|driverspecs|documentdb|mongotests|embedded|apps|bench|indexes)/',f),'t-top':lambda f:True}
for name,p in g.items():
    fs=sorted(f for f in rest if p(f)); rest=[f for f in rest if f not in fs]
    part=[];size=0;n=1
    for f in fs:
        if part and size+files[f][1]>270000: out[f'{name}{n}']=part;part=[];size=0;n+=1
        part.append(f);size+=files[f][1]
    if part: out[f'{name}{n}']=part
out['t-cases2']+=out.pop('t-harness6')
assert sorted(f for v in out.values() for f in v)==sorted(files)
json.dump(out,open('audit-notes/areas.json','w'),indent=1)
for k,v in out.items(): print(k,len(v),sum(files[f][0] for f in v),sum(files[f][1] for f in v)//1000,'KB')

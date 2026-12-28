#!/usr/bin/env python3
"""Makes REPORT.md out of REPORT.head.md, all.json and verdicts/."""
import json,glob,collections
F={d['id']:d for d in json.load(open('audit-notes/all.json'))}
V={}
for f in glob.glob('audit-notes/verdicts/*.jsonl'):
    for l in open(f): d=json.loads(l);V[d['id']]=d
DUP=dict(p.split('=') for p in '''a07-10=a02-5 a06-8=a02-5 a13-13=a09-11 a05-8=a13-11 a10-9=a13-11 a15-7=a12-11 a12-12=a03-14 a18-7=a04-5 a22-4=a09-12 a08-8=a07-12 a19-1=a18-2 t-top3-6=t-top2-11 t-sets3-10=t-top2-11 t-harness5-2=t-harness2-2 th4-4=t-harness2-2 t-harness3-5=t-harness5-1 t-cases2-1=tc1-1'''.split())
assert set(DUP)<=set(F) and set(DUP.values())<=set(F)
Q={'Q5':'Bugs','Q4':'Unify: one job done in several ways','Q3':'Centralise: constants, limits, formats','Q2':'Modularise: files with several jobs','Q1':'Clean up: dead code, stale comments'}
S=['high','medium','low'];P={'yes':'fix','no':'leave','owner':'your call'}
live=[i for i in F if V[i]['verdict']!='rejected' and i not in DUP]
esc=lambda s:s.replace('|','\\|').replace('\n',' ')
c=collections.Counter((F[i]['q'][:2],V[i]['sev']) for i in live)
w=collections.Counter(V[i]['worth'] for i in live)
t=['| Question | High | Medium | Low | All |','|---|---:|---:|---:|---:|']
for q in Q: t.append(f"| {Q[q]} | "+' | '.join(str(c[q,s]) for s in S)+f" | {sum(c[q,s] for s in S)} |")
t.append('| **All** | '+' | '.join(str(sum(c[q,s] for q in Q)) for s in S)+f' | {len(live)} |')
out=[open('audit-notes/REPORT.head.md').read().replace('{{TABLE}}','\n'.join(t)).replace('{{LIVE}}',str(len(live))).replace('{{FIX}}',str(w['yes'])).replace('{{LEAVE}}',str(w['no'])).replace('{{OWNER}}',str(w['owner'])).replace('{{REPRO}}',str(sum(V[i]['proof']=='reproduced' for i in live))),'\n## Every finding\n\nPlan: *fix* now, *leave* (true, but not worth the change), or *your call*. Proof: *reproduced* on a running program, or *traced* in the code.\n']
for q in Q:
    out.append(f'\n### {Q[q]}\n')
    for s in S:
        ids=[i for i in live if F[i]['q'][:2]==q and V[i]['sev']==s]
        if not ids: continue
        out+=[f'\n**{s.capitalize()}** ({len(ids)})\n','| Id | Where | Finding | Proof | Plan |','|---|---|---|---|---|']
        for i in sorted(ids,key=lambda i:('yes','owner','no').index(V[i]['worth'])):
            same=[k for k,v in DUP.items() if v==i]
            out.append(f"| {i} | `{F[i]['at']}` | {esc(F[i]['title'])}{' (also '+', '.join(same)+')' if same else ''} | {V[i]['proof']} | {P[V[i]['worth']]} |")
out+=['\n### Rejected by the second check\n','| Id | Claim | Why it is wrong |','|---|---|---|']
out+=[f"| {i} | {esc(F[i]['title'])} | {esc(V[i]['note'])[:330]} |" for i in F if V[i]['verdict']=='rejected']
out+=['\nThe reasoning, proposed fix and risk of each finding are in `audit-notes/findings/`, the second opinions in `audit-notes/verdicts/`, and the scripts that show the bugs in `audit-notes/repro/`.\n']
open('audit-notes/REPORT.md','w').write('\n'.join(out))
print('\n'.join(t),w,len(live))

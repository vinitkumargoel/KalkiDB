import sys,re,collections
import xml.etree.ElementTree as ET
def load(p):
    r={}
    n=collections.Counter()
    def walk(e,path):
        for c in e:
            if c.tag=='testsuite': walk(c,path+(c.get('name'),))
            elif c.tag=='testcase':
                k=path+(c.get('name'),); n[k]+=1; k=k+(n[k],)
                f=c.find('failure'); s=c.find('skipped')
                r[k]=('skip','') if s is not None else ('fail',(f.get('message') or '')+(f.text or '')) if f is not None else ('pass','')
    t=re.sub(r'&#x?[0-9a-fA-F]+;','',re.sub('[\x00-\x08\x0b\x0c\x0e-\x1f]','',open(p,errors='replace').read()))
    walk(ET.fromstring(t),()); return r
a,b=load(sys.argv[1]),load(sys.argv[2])
for n,x in (('mongo',a),('kalki',b)): print(n,collections.Counter(v[0] for v in x.values()))
print('only in one',len(set(a)^set(b)))
for k in a:
    if k in b and a[k][0]!=b[k][0]: print(a[k][0],'->',b[k][0],' > '.join(map(str,k)),'\n      ',(a[k][1] or b[k][1])[:500].replace('\n',' '))

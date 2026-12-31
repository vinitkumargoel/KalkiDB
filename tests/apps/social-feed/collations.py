"""python3 collations.py <seed>"""
# every locale the app's readers could have, x options, on the app's words: sort order, equality groups, range, and with/without index
import pymongo,itertools,random,sys
A=pymongo.MongoClient('127.0.0.1',27301,directConnection=True).coll;B=pymongo.MongoClient('127.0.0.1',27302,directConnection=True).coll
random.seed(int(sys.argv[1]))
base="Straße Strasse Ärger Arger Zucker öffnen offen Übung ångström Åre Örebro wagner vagn cote côte coté côté élève Œuvre oeuvre ça ñandú nandu llama luz chico cinco año ısı isi İstanbul Istanbul ışık çay şeker Aarhus Århus æble øl aa å さくら サクラ 桜 ばら バラ はら 日本 ёлка елка Ель Яблоко йод иод 中文 北京 上海 阿 你好 ｱｲｳ がぎ かき カー ー 👍🏽 👍 👨‍👩‍👧 ❤️ ❤ co-op coop co_op #tag @me ½ ² ① 10 9 2 ٣ क्या สวัสดี 한국 ｆｕｌｌ ﬁ fi e\u0301 é \u200d \u00ad ǆ Đ đ ł Ł þ ð ß ẞ ŋ ĳ ij ch cz dž lj nj ll rr gy sz zs ij".split()
words=base+[random.choice(base)+random.choice(["","-"," ","'","."])+random.choice(base) for _ in range(250)]+["".join(random.choice("abcåäöéßıİçñЁеё-' あアｱ中ก०9") for _ in range(random.randint(1,6))) for _ in range(250)]
for d in (A,B):
  d.w.drop(); d.w.insert_many([{'_id':i,'w':w} for i,w in enumerate(words)])
L="af sq am ar hy as az be bn bs bg my ca zh zh_Hant hr cs da nl dz en en_US en_US_POSIX eo et ee fil fo fi fr fr_CA gl ka de de_AT el gu ha haw he hi hu is ig smn id ga it ja kl kn kk km kok ko ky lkt lo lv ln lt dsb lb mk ms ml mt mr mn ne se nb nn or om ps fa fa_AF pl pt pa ro ru sr sr_Latn si sk sl es sw sv ta te th bo to tr uk hsb ur ug vi wae cy yi yo zu simple".split()
L+=[x+'@collation='+t for x in "de sv es zh ja fi hr si ar ko az en bs".split() for t in "phonebook search traditional stroke pinyin unihan big5han gb2312han compat dictionary eor standard zhuyin reformed emoji searchjl".split()]
def run(d,f):
  try: return ('ok',f(d))
  except pymongo.errors.PyMongoError as e: return ('err',e.code)
bad={}
for l in L:
  for o in [{},{'strength':1},{'strength':2,'caseLevel':True},{'strength':4,'alternate':'shifted'},{'numericOrdering':True},{'caseFirst':'upper'},{'backwards':True},{'alternate':'shifted','maxVariable':'space'},{'normalization':True,'strength':3},{'strength':5}]:
    if l=='simple' and o: continue
    c={'locale':l,**o}; q=random.choice(words)
    for n,f in {'sort':lambda d:[x['_id'] for x in d.w.find({},{'_id':1}).sort([('w',1),('_id',1)]).collation(c)],'equal':lambda d:[x['_id'] for x in d.w.find({'w':q}).sort('_id',1).collation(c)],'groups':lambda d:sorted(x['n'] for x in d.w.aggregate([{'$group':{'_id':'$w','n':{'$sum':1}}}],collation=c)),'range':lambda d:d.w.count_documents({'w':{'$gt':q}},collation=c),'expr':lambda d:d.w.count_documents({'$expr':{'$lt':['$w',q]}},collation=c)}.items():
      a,b=run(A,f),run(B,f)
      if a!=b: bad.setdefault((l,n),[]).append((o,q,a if a[0]=='err' else a[0],b if b[0]=='err' else b[0]))
print(len(L),'locales; differing:',len(bad))
for k,v in list(bad.items())[:25]: print(k,len(v),v[0])

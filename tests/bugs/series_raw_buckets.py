"""mongodump and mongorestore copy a time series as MongoDB's buckets (rawData): no reading may get lost or come twice, neither from
MongoDB's buckets nor from our own, also through a router, when restored again, and after a kill in the middle."""
import base64, datetime as dt, zlib
from bson import Decimal128, ObjectId
from lab import *

# what MongoDB 9.0 makes of readings()
FROM_MONGODB = (
    b"c-qC74Nw%<9l-y)cgO7=?>@W(?hX*v<HMv^n?r?2K9o?cI5u%I<ETk(5broO8o&dU*i#oxg~YS#Ac>IJplM7y85_mcCT&xp#u&eXHYTH{>7YZcnsy?mu?k(>zPHOBcYq+lOm<-Z``-WK{rBB__x`{0CIYAz!h9@LZZI1Gw1rE&@NDvN?(od_R#zRJx=ZCLEvfLAE`wqU"
    b"z`U~9U%sTY1Zcn>&n+o|M*LtVKIGC>0Q_e)_d2$uR)Ty@%rlor4@~J&0LwB^F1j2TEXpg2DvDV*s7fJ|#Hy5(>gT~mT5hRDW%c;nngU?;7JDH2n(Wpu!%;xH#5*3`5f{#}sIoW5?@>~YWuZ0EIZh@y{_|-{%8}~HaW>s2$B7X+l1RNdl2-p5{nXGoj-QC9-BY@vqyk<6"
    b"X-<nPiU5(Y@|1$gTZDTmaF>Pz{S0?$t^MAgpV20YwvZ??(?pT{;r6r>H=CE{wu$e2d{Y#!d@k#sIwXpJ&S?{$Qm+whS+W!h4~dK@J6`!bAn6s^*}PQJcdi>H$teAQMN#{q*nCU0iPefi3LNTHkoKj5HnAaX;Qsk)xK4G5B53g3KT6(?0cxX#Gjm?f!PTl+N4=VJ(7u>V"
    b"s-E)Etiu;mPZg+urt@m(JS`_JE&2z_RA^SheiDQVFTXuZjytEpo#STQTiu>IPYy%wzHATU%l2(``?49_@HOQ4wEMG8#3Y?Lf$gLY#*H1^IUXk4Cpk!V*n!FR;Ajmw+PzJG^rc{XqV;6^NPHaD$H?K`+MKgz=O?|k^i2i_b7LO{JCT@jyUxSlynMK=+hAy@e{zEZG-Q$f"
    b"jihgulIL~jCT-a~!RXCx#qxt=o}+qi``&AI*U@91-9%#j?ne&mU7dDUd){HJKh|T1WfRut8olj7)wxMnDt3wt+ez__t|&c;PyA}6few;^U3}B{D8u%=9Ao4F?R#atVu$sulk|@E7Crx0J!mSRo4lAV{0+hDVTahc!vtOA)@bU|lba%;qf<|A*hH4Sc2V|{U8KEacNcL@"
    b"u(@x?x7CjA0tigbO9jm`h*jfBu!MImZzT8e0JlX^T$c>cw>{i`(&pmjwurxy7T3hXmO=D9G2rG=Q4W3ETZR}Q(mqm8>=)m!8dT2@^#;QYINTZJ`v$z585zzD4V55&C&h3RnO76f&cPjbJFueX?-XFD&vv*8-^rgJXzK3uZWv7ei{Vb$NVlcZ22D9ECf|#6R5A3Dns%~U"
    b"C(Bl_w6hHVtH-h|J(i`@%ZLKE{VYx6|8#mRHlUqSKhbNQq}wU^Iazvz+MLg&ab^QKC8hJR1YV<h4;WNqefKuZP7kbgoH+qsqy!cu+<X<hjzGTkH=lL<+Zy~x#m)4;>j>sr#OqaWF~K&|y6sgzjtTzUAWp5irb5XX+QurcMfg>!eKV&w3$Db<MP({2`h8se6QOk(!8x(j"
    b"XMkY?v9@`t5T6))Bj%%Wu*V1E;-@^bzABavG#OfA{8Md#t@^w@%QNEwE3_?htER*Y(=(6!iMwbKPO|sC%xy9YbCYUHxh$j57JqpL?9L2)n#g2@CX5NL(aqfp?<WQ7<5sPOsR@DAqwZ_r9<~bG#?-vZT`&u&$(Jj*YNPP$go0VzI280*n^V`H)&*9@<{eqCkLQE?jLl_L"
    b"shZ$CWX}y1I)k@$mDbRu<lvjyu`fcIEs$ZEbcB1~DtzFqe}h{%N|-tNR-o)SgFdxg%BXq=1@cVXc>ig8z=`1R%lF3z)H-g%@@<yjIkfF21k(b@QIiz1rUWyXGh1Q1J#flWaH?#d33a5+ty^A)s!(Ohs)bcAnz}_h>{x?88;w*aexIxgJ-l#%tQcItg~Vp^)OlT$FKv&!"
    b"-6KIm3d=I$rH!hAH+|h>VHXcYc~+C#SyA<MI8yWNRP2AFr`@gC@!eB!frc}XFC~Mn@W`dmO4d~9?h1Hb2VSW-z}1UXM1-pmQe+&Au5yAZN4VICs&aa&qNa#yh{&*=9DjFYwWJg=-+2N%O$r0`$Qr3`I;a$2$D%w*eHA$(&UBJo_{lO{e_{K37Dz&mEO-p{N5Z$lNN5-k"
    b"3Ck7Sq6R}kst*#<gCQXmwW6rLD@w+^@VG7+^XA<c2=j7(8jX2#2E#m86y~}5V&0w6jp{|WZaqY@4Q!<ADb~TN*?ibY6~r*qLJL;}wM9PMU%)jK`BZrf;6Fx7J%(ceq(rdIUu3rNk?UU%Vzwa&fvE(uip)5eL&!rIH3+C+)*$RMF5Bm32+?2<#wR@xy(fEnHbD{m;PWtb"
    b"*s34P_&nO|>u2Xr;FmIlS0px)A!irk>xC(dI1P-1PHrinB(avHGFhj*L<HmT<Oot$oV*!Zdsd`gUZKiLjaZp@B|kD*Ua`HKH<FRsm6a}SIzDnIC~Onnlz6k(M6it#u)pB|Y@-Bx$halT*ba^e#<_e|VVtg!Fv`f;r-yMMdZ2Hi{l89FgLjz3ILW<?lR^zr-wwqp_lkY^"
    b"ZyIp0frgV1KWITb9Y)MDL(L?APwLfSBswH!_6;~()aX0FQ0T%B1xq7I;2X`rPzemy9u8vM6=;uiu??1(A~{7dAoNUtmoUUgFry}<<7e4)34yduwS+)rbh?B<^jI}vBW#e)`X$U!6DO=nXC*(U<`9(+V~pl;;e#^_Jr`!-i4baa?AB0*6-_fVK1}UXp^fQ#8bVhPGNztf"
    b"6gsX$uQ;w|Q)LEWblj;&;mdU4wBvzKz@IAYPnfj>x*WnbE3S9e#|h7y&(FSw5`~`_7IcTcN<gf+Z5OpU1|2pOK0#f)Uueo``9nvY0X@X7^M_XI(ZR&VJSt@1g&FbZr$Iudur{&n3wWIs7TCnMAu~zHk88Qm@!NQ$ay2fZ55@{HM%H|-!G?C48{eahS~T65T13^lgnwk7"
    b"Islngp?HkDp<_%e`YLJGOv-N*RwQ&h4t9i|v^FNw2XyGBIrT%zt3|&wHa<t`HRy+^<-yQ6Cy%b^SW9SsGUBy`)iBv6FqZR&JH9lcT4!4|_4p{kF?z?(;JQ)RX@fb?fY2w_!UyOndQ>^8?F@BMi&9L59JNV<4xy7b;OR8ss@<I!x-c4<8B;AhYZrcJ>1geE*@O<H@wK5<"
    b"2>mE!&jPB#Bz$Z)KLd$|DxuZH=3gsvbnivLy{(0Q48ccLe0+a~XzBe$G_r1us3OQ=9`Vbmix1uE{Y6wR)guvrR}Oa>0ovumKU{T$(Lk=Rzw-q8Gel&e6Hx&5@w{`%ub{y_3nb_De?FIv1^")
T = dt.datetime(2026, 6, 1)
SERIES = {"timeField": "t", "metaField": "m"}
bad = []


def reading(i):
    x = {"_id": i, "t": T + dt.timedelta(seconds=i * 7 % 200), "m": {"d": i % 2}, "v": round(20 + (i * 37 % 101) / 10, 1), "n": i * i, "ok": i % 3 == 0,
         "l": Int64(i << 33), "s": f"state {i % 5}", "o": {"x": i, "y": [i, 1.5]}}
    if i % 4 == 0:
        x["dec"] = Decimal128(str(i / 8))
    if i % 50 == 0:
        x["late"] = None
    if i % 60 == 0:
        x["id2"] = ObjectId(b"%012d" % i)
    return x


def check(what, c, n):
    got, want = sorted(c.find(), key=lambda x: x["_id"]), [reading(i) for i in range(n)]
    if got != want:
        print(what, len(got), "readings", next(((a, b) for a, b in zip(got, want) if a != b), ""))
        bad.append(what)


def buckets(d, name):
    """As mongodump reads them: with getMore."""
    r = d.command({"find": name, "rawData": True, "batchSize": 1})["cursor"]
    out = r["firstBatch"]
    while r["id"]:
        r = d.command({"getMore": r["id"], "collection": name, "rawData": True, "batchSize": 2})["cursor"]
        out += r["nextBatch"]
    return out


def restore(d, name, b):
    r = d.command({"insert": name, "documents": b, "ordered": False, "rawData": True})
    if r["n"] + len([e for e in r.get("writeErrors", []) if e["code"] == 11000]) != len(b):   # MongoDB also says so of those that are there
        bad.append(f"insert: {str(r)[:300]}")


def there_and_back(d, where):
    theirs = bson.decode(zlib.decompress(base64.b85decode(FROM_MONGODB)))["b"]
    for n in ("theirs", "ours", "copy"):
        d.create_collection(n, timeseries=SERIES)
    restore(d, "theirs", theirs)
    check(f"{where}: MongoDB's buckets", d.theirs, 300)
    d.ours.insert_many([reading(i) for i in range(3000)])
    b = buckets(d, "ours")
    if not b or "control" not in b[0]:
        verdict(True, f"{where}: {len(b)} buckets for 3000 readings, {str(b[:1])[:200]}")
    if not all({"_id", "control", "meta", "data"} <= x.keys() for x in b) or sum(x["control"]["count"] for x in b) != 3000 or len(b) > 100:
        bad.append(f"{where}: our buckets: {len(b)}, {str(b[0])[:300]}")
    for _ in range(2):   # the second time all are there
        restore(d, "copy", b)
        check(f"{where}: our buckets", d.copy, 3000)
    d.copy.insert_one(reading(3000))
    check(f"{where}: one more", d.copy, 3001)
    n = [d.command({"count": "ours", "rawData": True})["n"], len(d.command({"distinct": "ours", "key": "control.version", "rawData": True})["values"]),
         d.command({"aggregate": "ours", "pipeline": [{"$group": {"_id": None, "n": {"$sum": "$control.count"}}}], "cursor": {}, "rawData": True})["cursor"]["firstBatch"][0]["n"]]
    if n != [len(b), 1, 3000]:
        bad.append(f"{where}: count, distinct and $group say {n}")
    for cmd in ({"update": "ours", "updates": [{"q": {}, "u": {"$set": {"control.version": 1}}, "multi": True}]}, {"delete": "ours", "deletes": [{"q": {}, "limit": 0}]},
                {"findAndModify": "ours", "query": {}, "remove": True}, {"bulkWrite": 1, "ops": [{"delete": 0, "filter": {}, "multi": True}], "nsInfo": [{"ns": f"{d.name}.ours"}]}):
        r = attempt((d.client.admin if "bulkWrite" in cmd else d).command, {**cmd, "rawData": True})   # what is not possible has to be refused, not done to the readings
        if " 72:" not in str(r) and "'code': 72" not in str(r):
            bad.append(f"{where}: {next(iter(cmd))}: {str(r)[:200]}")
    check(f"{where}: after what was refused", d.ours, 3000)


s = Server()
there_and_back(s.c.d, "server")

# killed while buckets come in: each is there whole or not at all, and restoring again completes them
b = buckets(s.c.d, "ours")
s.c.k.create_collection("ts", timeseries=SERIES)
done = []


def feed():
    try:
        for i in range(0, len(b), 2):
            s.c.k.command({"insert": "ts", "documents": b[i:i + 2], "ordered": False, "rawData": True, "writeConcern": {"w": 1, "j": True}})
            done.extend(b[i:i + 2])
    except pymongo.errors.PyMongoError:
        pass


t = threading.Thread(target=feed)
t.start()
until(lambda: len(done) >= 4 or not t.is_alive())
s.kill()
t.join()
s.start()
have = {x["_id"] for x in s.c.k.ts.find({}, {"_id": 1})}
if len(have) < sum(x["control"]["count"] for x in done):
    bad.append(f"a kill: {len(have)} readings left of {len(done)} buckets")
restore(s.c.k, "ts", b)
check("after a kill", s.c.k.ts, 3000)
s.kill()

with Cluster(shards=2) as c:
    there_and_back(c.r.d, "router")
verdict(bool(bad), f"time series as buckets: {bad}")

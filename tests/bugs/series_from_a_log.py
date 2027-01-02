"""A log of MongoDB tells of the buckets of a time series, and mostly only of what differs in their bytes. Who keeps a copy in step with it has every reading here, in one that began empty and
in one that was restored later than where the log begins, also on the next primary of a set, after a kill and when the same is told again."""
import base64, zlib
from bson import ObjectId
from lab import *

# what MongoDB 9.0 wrote into its log for inserts, deletes and changes, and what was there after each of them
FROM_MONGODB = (
    b"c-rk;X>e56l|J3AM%{qWL#)CENi1TE<lYz77Fs}nu?V{tNK4%<+Gw-7B@2UtK(awzFq;XEgAI-ykW-m*rIM+*GEOn^OxS)T<EfcRW+vq%6MO6$PbRUG84KGm@1ApB_j}!~C#gd`Qz>;(oZIi+x1IZ)?|k>XtFEmC$ce?nZ85le6@bYG+l=y-R{6Wnh~MiB0LIofkiS6#7+Ydsm0RuMhVr=$%^@(g"
    b"!t?TXV?%p57!PBwX0S9gb;u`e4~J@7Lg6kjnBvjqa4g&&4aZ=Q=q|q3M8i!XJR%Op=5Rci+|Ufh#`a)KM^msp8s7^Rc~dOh(ApA;fmGkouqPb9JJ_|UE!eV2**XEh5{Y(&L#uFiw51W`8#lE&;DCH^K|?SeY-(++4M7pm#~2NTTjDTJZn}bzklpQemie5nhB8;g9xU_O{Qfe#*KZ5jBF=~><Q4t#"
    b"VQLeH`CJZnB;@p$MM7a)nJe7jF7tVv;WCfk>+;sS{S6VDN4~3QY;*GA4Pdgv&tWK+HYZ(*7nP4Bw@97XFzpHN1-IOggx|!If+Ra4-rm|&-W+WykEd)3cJU_pYQg3(I<$G0eOG*!ot(4;J)(U+Z-XZisrP!z>RnEU{Cv((S-mf4FRQnCeZgRZv!TK6N`F4ciSL$29?aruQmmty+$}$LeJ&$wN-iR6"
    b"jtW^(bi){SL$mO~Kg(ZocSS?+;GNgIKm5toAAfiDf-5F|Bxn_9?+mxcqOC3D68X7duGlJ$5g%(D;DblHUyv_j=!C?_Bzt369cA}*w6NRA&v<x9h7v53Tjn^76ZdFM91Ui1%3QHgqH~x#sgD6vAK~z+nVv2aShDca)!}-{Fv!FIVr7b#xZ`{OmEJMkO9ri%Qam6ZqV^JQPI^+gf{vH2rhCZ&<ti_A"
    b"q<iTdadUGyc0$oe1l|&@nBu3k;#&tu$x%1rEyRQuzCb$@&M=ZQe)3T&WCC~yK6$%n*29Cs#9@{=v=zpRM-8EY?g=*%a1bZuE@RYPHY5?#nduzIHb9oJa(=E3Gm*o-_dh8PD;UIK86WoC1oKE7Hk8vxh%ndfcbI8#hvksN&V7>Nu;LLREN^Ip-7U81Axw0zWrHyH=jt#sIqb--6o)Mw5yJB1({vk$"
    b">#(7mJ~D(UY4a{|PV%^9r!4M3A4yJhfaF4SNN!57hD3txUK$WY_?t1DWX(C4WIxj%h3^<rN8!9dJqml%Mxl&HLCzz0(9TIhJH(LC<KeD&u`Mx7OQ?fG8K&(tOqVM6Ylmq~Kz+Oel7m(t?j{P$g^Oc|#N6&rZ_&r7zT}}dd##g7*PpTBf59L2&PonKJzS#!^JoTaw%FM-mIutpy>r=408R9iYrrr="
    b"Y(G?aVs5SYr`UB+EPKjA0Nbj$)+%wpg+Ak~D_@#i+ERGu>5}T6`1tq#`X7Jb`}IFO{{GuL7r*}fD-&uBg;OR~ZRxAs6+Cr%Q|-k5?y0Z7_tAyOXEOobvt%V7{$Gv%4jTW9t8e%C+u@Kh?kB~6G88tXjeq7bv6>hB7M`8c^<3e(ftOEI8>7AR-d+FTPxnWEwb`^|*^hFrn&$lHxBq6_fvdr7d4Kp}"
    b"NAAKm|L(0L@mJa&m7o5IHCudSi^c3n<+^bsq#}9nF(fZuU-ID{OMaZBNOl|EvShcTWRvU;7?0Kod1zgDx02lr`Di@^9=jJNqV+)mT0i1Oa@b%pT02ZZOV1`boG=Zo3#OxWLm^rZI#+Ud5q^@x2X~_N!%Tc28_}}Ujx#;U>5!c+tP@Jmy3p5>(+zXbdMJxHy*THQoIWT;>xcR185=A>Ylnqs9k2+k"
    b"6BeU&VKS0jZj21c<sm4zyhP<LAEH)r`N57Zwoy2^?chY~02f*(&F9=MLWbK7UbG(Yq4k0vtq-G0a{FN^j+G5nw&by6kVqZ}tU&98m1tckOC^sRD$sfm_mam8m1uoXh1L(%IOsO0L2HNAXdSQytrKd|x-c_KUN@{m>w)!Xy@0vV>w^tw{csPW#|Cw1?XVH81HOpX37gQmU^7}bY(eXxDD`<^8(JS`"
    b"4aw(6_E06fm(K@;kbT?A32%iN6W%GKF5#^+rV<|3ITD0-G>!0Tl7zRIcFw^dB>Z*3y|T&KOHp9MZ%Li9k`C}H1o#9Ipp^S45@7NqPiRi^L?YCQ1y2zR?i5_nihj&J_#w04@7exN=XMU7n1R+pPC)!i+dwqA7`b1erm1RbN=>gP`LY9Sk<-dGoJJ(5aGEmz8>h{yD>S?*LJN9Rc~h~uImUy5V#%VJ"
    b"7j<f`SueJJGuu2naQ5iRH$J*L$qJLtT{3MxYTX&>e)r_ssn2y!JblL5A6!-hrAFJ7Z1V7n`mo%Z2FpqfET7YZrH6J3@2lz;NpRh#fy8~f2z`<e`tjIQgg&V`$&-HsLNndYh!C22(6deCd!IiuZD#DUbuiF;Pz3u7uNB-Tz>YXbGKXWT+IcfA9J5mjJvpOFVN@ynIVc6mPuWlM+mT}=zXR?^>x2i;"
    b"x{$6UzZ-U;^}v_VdLf9`hr}ZJ{m?*own2y*b_i3$0TF6Ap^+Lc*i8*LM5*Dyl7rmv;;Rq2;e#e>__5G0M~Dqts9~p)tz8b5HflKGA!@j=f+08D5Tk|%;?(fUDFquoVn(|hGY?bD*`SLWcAU$}4F^0z4JYiQh70yn!wrv8!vkNYh8JI-$PFKKQ^OAjDT?JeH#O|gLk$P?Qo{+4QNsm~Q^O61so{Ym"
    b")bK(dHGC*{<c6QJN>br{t3MzrZ!;8ycZ?L?U+SmQW~1JFgUcB!;&s|WIA+2z>U26gpfC7R=D%1yuhWXXgaA}cd-Vli%A}YRzc17Kh=&bWMPE-<^fuEzyyW4rH_qk5i}^Qh3;^7CF+VY(91G`e4aon@>U?wK=6?0}?iDMF#H3r0TW(6NW#QP%a@MJtG*4uqn~4lhm3<pk_J#j?tB&+mt*H{9-d^#4"
    b"wWXw2T5BmmyUJ3L$c*MrjPAs10!QFt-^N9!dqa)m-><kZVefa(A9($r*8Zma+a_~uP4DKvt(*Re<(+4%$KLzuje!f1x8MKx@0VI(S>PSZ&WLsQivG~??upSp|H&DpZ*ERkBm=|I%x23xaf>CC#EUIy8%C@Ff2<GO$BlZga)t$56<!l{QGFe#16)M|s_>eSi2AxPGjQFRUJ)H5;NDNbRSLL$iXa-J"
    b"09HnC8h~ZUelj2^YemtxUwztkNKR)r257qgyry!Jim!!%i`M))|DmrGp0f<}@37XKe%Ie0bgZBE%jteY{!`z%Ua;$DMTZ}7|2mqxu=4EeEiYZGwn9z+_JR{<3wv_UE>R0ZMEwFnz3_NX6@LixRlU`g*_MgxrP+^5Ijf|c3Mn0tmf>h*v#sJt@hYiAsUxLrz#^Fsi)1%570F08{?b<}&*r{fb^PY7"
    b"|K?sdld^H-nz6}*H)$r#IEFN1E@?&!X+|q)#&M(>$CGBvBh8pkno(lSIFU7D0c*xdtQn`UW}M2JaT;sJ>8u$GSu@UH&3FfE#+j@cXR&51V$E30nz4j6<80Q9b67LZWzAU1nsGjB#s#by7qVtt#G3I7tQpH#GnTVvyo)uXjWwg4HKT(yqmwnGi#4O0HKUg`qmMPCpEctW){IM8GcIS%xPmp~O4f`4"
    b"){GUb8CS7ptYpnt#hS5(HREd5jB8jk*0N??%bIZ=YsU4g88@(IyoWVo9c#votQo(^nsGC0#x1NFx3Xs3&YE!tYsPz7Gv3FV@qX5f5!Q^2tQmK+W{k3Ce2_I`6Klq1){HHz8QWMhKE#@_oi$^OHDjDLV<&6Ihgmarv1Z)Mn(-0VjQdzK?q|*TW!8)bSTlCBW<029#zTr`>`^phuc8?rQ#9jYMKc~z"
    b"G-IEl8J|!zV~RNXmx}@MmQB3oL2)GROBP2l(9JQ6(%!mFqXIyFf}3-*ojZ>5z$g!l^1%NI4|w2K0rS8e`N#v4^|j{pwD*4B)4cb4Ag$i$Pu3f!CwC^ap(UVH6iaAtA&JOeOi;~!p3>9|s|{GvTTUgtMon2v%=qE9%>a(QV9*qu=h3x_=vsnlK$(zeUhvPPewEbEO2U(7QtHZFo~BSf$lNF?v1IqJ"
    b"p##h4Ko`~kQ>Pco0fX-N6R#%wn9p-<xU0#Y=C}Kov~PC<s{<*k$++W{f=AOjj&L=ZI7Gdg>}l<4GUW;xyp(vlOsmOC^@Hc<X~A<%6Fe)^f@evx;I0ji*QTn%<ESP)Iw(AvDLf*Y@DQX5{kJPTmdkg#eS9K1JemqOp?a`+Jk4{~RAIR6)ZC*;7;q%p3WO486V#P(j@wzPxK+aIGj(|RG~qQ@Go7yy"
    b"6EMr~Zl!I=W))q9{_2X4)6~{GpwF^KU6#F6nTcf)JI@fF&df+6ez?n?eqi}iFRarEHWw~I(edG)v|!slM6fL#EZDkdse<j8CfH0AY@d*qnD;lScz>A$Q%$xpdT)V-iV=+y`4a0?m&h9?)IS|=CQ*=`mPt}~WV5{QwnN{f3;n>VL7{(~MtAq@kwgCt8Tua#dx>N=EB<t#?|~kDA1+CQ{`?`Jzicq*"
    b"*OjWEe?kNOw=_$nGC+T+^xE{N45f;bxW{}|k4&OTjqLHmMD{1cC2<j2#UI|fm9}BzNcL(pQAcJ?q#cFJpg#&Z8AkzKf0Bm7w`k;8{VR*iYypEFR^>Ta4g_?tIzC&h`rvE&UfPs~)xZ!~T|O9Ai_2A5J*C0we~_2{ZBVQ(k)}GwOuA$m9IF~1Wx%TD)qA-{;M2SMRDu7|aOqgVXc`@-?ie|U{kI>)"
    b"=D|VyERB=JF>(-p-||yK9bC}^v1XNICJ>Ly62wZK>PMq>s?j>tXr1cws8it@ho_V^4o@p<9F8h$9G+3uI2=>fI2>2jIGj+{IGj}0IGj?}I6SMZfc?cc10s!kls{a(n=0Yes!Dh$oe_t}tcexW1~q5o5@%S6GsY2T<Pm4&6K6~$&X`1;F@-o|8goV=bH*La88ewPikLG>m^0=uXUu2LSje1F#+-2%"
    b"bB3Kc!^xcCX3p?3XZV>jmNI87XU<s3oKeA?QOTUKnmMDEIb$7j#y!j#8<{h<FlX#w&bW^`qmely%AC>6obeEIMvOV*Vdjjz%o+QbGY&9k9AwVuVa|ArIpZ*MMjvy=lgt@UGiN-*oN=5v<0NxN3UFS1J|L9MCNl%)8vVudR{a`To*_NiTpw<Y>~!WD8Az!$vWwI)uwPpv>rU3l#%5Xv(n|HOJE{Kl"
    b"TQ?njP<fr65I0yfn@&YDaZd-+mMWS%=`6`g+xefBuiO8J%fW5`D#06Y$*q@tuV*SgM)fsHahin88=@wipG8d?z1vUTUC^DXV7^KU<^(C23`;d%di~0T$;UR@D{8m&{eDVK)c=6Y0+S7iDP*Ze(G=jUg=@<tnrV{WGSK1u-N(>MXOD4|wf;O<ODLVwtaQG@O6LqKo#$BTe3g~X^Q?5f#!BZbE1efu"
    b">Ac8F=Nv1Y^Q?4UVx{wSRyr@U(s_lI&No=;TwtYhk(ExrmQ`OrFNa-Dlz+D1-zgcRFI2x>usHP>3p&$(v7l4^iv?m%-MPyy2SIzZG1?Mr+SC?qz|*Ac7iS+&SEIKGo&4uiG6C&Kxr@PmK>>d*LCnNbepCS`XLLPl;ujRk1dic<0Wa^SVg"
)
told = bson.decode(zlib.decompress(base64.b85decode(FROM_MONGODB)))
steps, bad = told["steps"], []


def check(good, what):
    print("ok  " if good else "BUG ", what)
    if not good:
        bad.append(what)


def apply(c, ops):
    for o in ops:
        r = attempt(c.admin.command, "applyOps", [o])
        if isinstance(r, str):
            return f"{o['op']} {r}"
    return "ok"


def same(c, step, name="m"):
    d = list(c.rec[name].find())
    return sorted(x["_id"] for x in d) == step["there"] and sum(x.get("v", 0) for x in d) == step["sum"]


kept = lambda c: [n for n in c.config.list_collection_names() if n.startswith("seriesBuckets.")]

# one after the other, with kills in between
s = Server()
steps[0]["ops"] = [o for o in steps[0]["ops"] if "create" in o["o"]]   # (tools make indexes by themselves, see below)
for i, x in enumerate(steps):
    r = apply(s.c, x["ops"])
    check(r == "ok" and same(s.c, x), f"step {i}: {r}")
    if i in (2, 5):
        s.c.admin.command("fsync")
        s.kill()
        s.start()
if bad:
    verdict(True, f"time series from a log: {bad}")
check(len(kept(s.c)) == 1 and s.c.rec.command("validate", "m")["valid"], "the buckets are kept, once")
r = [apply(s.c, [o]) for x in steps[1:] for o in x["ops"]]
check(set(r) == {"ok"} and same(s.c, steps[-1]), "all of it once more changes nothing in the end")

there = s.c.config[kept(s.c)[0]].distinct("_id")
older = [o["o"] for x in steps for o in x["ops"] if o["op"] == "i" and o["o"]["_id"] in there]
r = s.c.rec.command({"insert": "m", "documents": older, "rawData": True, "ordered": False})
check(older and [e["code"] for e in r["writeErrors"]] == [11000] * len(older) and same(s.c, steps[-1]), f"an older copy of a bucket brings nothing back: {r['n']}")

# as tools do it: whole buckets are written and deleted by their _ids, and indexes made on buckets
whole = [o["o"] for x in steps for o in x["ops"] if o["op"] == "i"]
d = s.c.rec
d.create_collection("w", timeseries={"timeField": "t", "metaField": "m"})
count = lambda b: b["control"]["count"]
r = d.command({"insert": "w", "documents": whole, "rawData": True, "ordered": False})
check(r["n"] == len(whole) and d.w.count_documents({}) == sum(map(count, whole)), f"buckets inserted: {r}")
new = next(o["o"] for x in steps for o in x["ops"] if o["op"] == "u" and "$v" not in o["o"] and o["o"]["_id"] in [b["_id"] for b in whole])
r = d.command({"update": "w", "updates": [{"q": {"_id": new["_id"]}, "u": new}], "rawData": True})
now = [new if b["_id"] == new["_id"] else b for b in whole]
check((r["n"], r["nModified"]) == (1, 1) and d.w.count_documents({}) == sum(map(count, now)), f"one replaced: {r}")
r = d.command({"delete": "w", "deletes": [{"q": {"_id": b["_id"]}, "limit": 1} for b in now[1:]] + [{"q": {"_id": ObjectId()}, "limit": 1}], "rawData": True})
check(r["n"] == len(now) - 1 and d.w.count_documents({}) == count(now[0]), f"all but one deleted: {r}")
r = d.command({"update": "w", "updates": [{"q": {"_id": now[1]["_id"]}, "u": now[1], "upsert": True}], "rawData": True})
check(r.get("upserted", [{}])[0].get("_id") == now[1]["_id"] and d.w.count_documents({}) == count(now[0]) + count(now[1]), f"one put back: {r}")
r = attempt(d.command, {"createIndexes": "w", "indexes": told["indexes"] + [{"key": {"meta": 1, "control.min.t": 1, "control.max.t": 1}, "name": "m_1_t_1"}, {"key": {"data.place": "2dsphere_bucket"}, "name": "geo"}], "rawData": True})
keys = {k: v["key"] for k, v in d.w.index_information().items()}
check(keys == {"m_1_t_1": [("m", 1), ("t", 1)], "v_1": [("v", 1)], "m_1_t_-1": [("m", 1), ("t", -1)], "geo": [("place", "2dsphere")]}, f"indexes on buckets become those on readings: {r} {keys}")

# readings of which no bucket is known can't be changed by one
d.create_collection("own", timeseries={"timeField": "t", "metaField": "m"})
d.own.insert_one({"t": now[0]["control"]["min"]["t"], "m": 1})
r = d.command({"delete": "own", "deletes": [{"q": {"_id": ObjectId()}, "limit": 1}], "rawData": True})
check(r.get("writeErrors", [{}])[0].get("code") == 72 and d.own.count_documents({}) == 1, f"refused where no bucket is known: {r}")
for n in ("w", "own", "m"):
    d.drop_collection(n)
check(kept(s.c) == [], "what was kept goes with the time series")

# what has expired goes, and a late change of it is no error
s.kill()
s.more = [*s.more, "--setParameter", "ttlMonitorSleepSecs=1"]
s.start()
d = s.c.rec
d.create_collection("m", timeseries={"timeField": "t", "metaField": "m"})
apply(s.c, steps[1]["ops"] + steps[2]["ops"])
home = s.c.config[kept(s.c)[0]]
check(home.count_documents({}) > 0, "buckets are kept")
d.command("collMod", "m", expireAfterSeconds=1)
check(until(lambda: home.count_documents({}) == 0 and d.m.count_documents({}) == 0, 20), "buckets that have expired go, like their readings")
r = apply(s.c, [o for o in steps[3]["ops"] if o["op"] == "u"])
check(r == "ok" and d.m.count_documents({}) == 0, f"a late change of one: {r}")
s.kill()

# another member goes on where the first one ended
a, b, c = all_ = replset(3)
majority = lambda s: s.c.rec.command({"insert": "mark", "documents": [{}], "writeConcern": {"w": 3, "wtimeout": 20000}})
for x in steps[:4]:
    apply(a.c, x["ops"])
with a.c.watch(max_await_time_ms=500) as w:
    apply(a.c, steps[4]["ops"])
    a.c.rec.plain.insert_one({})
    seen = []
    until(lambda: (seen.extend(e["ns"]["coll"] for e in iter(w.try_next, None)), seen)[1], 20)
check(seen and set(seen) == {"plain"}, f"change streams tell nothing of it, as with any time series: {set(seen)}")
majority(a)
a.kill()
next_ = until(lambda: next((s for s in (b, c) if primary(s)), None), 40)
if not next_:
    setup("no new primary")
r = [apply(next_.c, x["ops"]) for x in steps[5:]]
check(set(r) == {"ok"} and same(next_.c, steps[-1]), f"the next primary goes on: {set(r)}")
verdict(bool(bad), f"time series from a log: {bad}" if bad else "every reading is there")

"""What must hold at any moment, looked at in one snapshot while others work."""
from decimal import Decimal as D
from base import *
from setup import INV

def check(e, hint=None):
    """Returns what is wrong, as a list of sentences."""
    bad = []; k = {"hint": hint} if hint else {}
    def say(ok, text):
        if not ok: bad.append(text)
    gl = {x["_id"]: num(x["v"]) for x in e.agg("journal", [{"$unwind": "$lines"}, {"$group": {"_id": "$lines.acct", "v": {"$sum": {"$subtract": ["$lines.dr", "$lines.cr"]}}}}], **k)}
    ba = {x["_id"]: num(x["v"]) for x in e.agg("balances", [{"$group": {"_id": "$_id.acct", "v": {"$sum": {"$subtract": ["$dr", "$cr"]}}}}], **k)}
    say(sum(gl.values(), D(0)) == 0, f"the journal does not balance: {sum(gl.values(), D(0))}"); say(gl == ba, f"journal and balances differ: {gl} {ba}")
    st = {x["_id"]: num(x["v"]) for x in e.agg("lots", [{"$group": {"_id": "$kind", "v": {"$sum": "$value"}}}], **k)}
    for kind, a in INV.items(): say(st.get(kind, D(0)) == gl.get(a, D(0)), f"{kind}: stock is worth {st.get(kind)}, account {a} says {gl.get(a)}")
    mv = {x["_id"]: (num(x["q"]), num(x["v"])) for x in e.agg("moves", [{"$group": {"_id": "$lot", "q": {"$sum": "$qty"}, "v": {"$sum": "$value"}}}, {"$sort": {"_id": 1}}], **k)}
    lt = {x["_id"]: (num(x["qty"]), num(x["value"])) for x in e.all("lots", {}, {"qty": 1, "value": 1})}
    off = [i for i in mv.keys() | lt.keys() if mv.get(i) != lt.get(i)]; say(not off, f"{len(off)} lots differ from the stock ledger: {[(i, lt.get(i), mv.get(i)) for i in off[:3]]}")
    wip = e.agg("workOrders", [{"$match": {"status": "wip"}}, {"$group": {"_id": None, "v": {"$sum": {"$add": ["$cost.mat", "$cost.lab", "$cost.ovh"]}}}}]); wip = num(wip[0]["v"]) if wip else D(0)
    say(wip == gl.get("1400", D(0)), f"orders in progress cost {wip}, the account says {gl.get('1400')}")
    res = {x["_id"]: num(x["q"]) for x in e.agg("workOrders", [{"$match": {"status": "released"}}, {"$unwind": "$components"}, {"$unwind": "$components.res"}, {"$group": {"_id": "$components.res.lot", "q": {"$sum": "$components.res.qty"}}}])}
    held = {x["_id"]: num(x["reserved"]) for x in e.all("lots", {"reserved": {"$gt": 0}}, {"reserved": 1})}; say(res == held, f"reservations differ: {dict(list(set(res.items()) ^ set(held.items()))[:4])}")
    ap = e.agg("invoices", [{"$group": {"_id": None, "v": {"$sum": {"$subtract": ["$amount", "$paid"]}}}}]); say(-(num(ap[0]["v"]) if ap else D(0)) == gl.get("2000", D(0)), "payables differ")
    ar = e.agg("customers", [{"$group": {"_id": None, "v": {"$sum": "$open"}}}]); say(num(ar[0]["v"]) == gl.get("1100", D(0)), "receivables differ")
    gr = e.agg("receipts", [{"$match": {"invoiced": False}}, {"$group": {"_id": None, "v": {"$sum": "$value"}}}]); say(-(num(gr[0]["v"]) if gr else D(0)) == gl.get("2100", D(0)), "received but not invoiced differs")
    for kind, c in (("JE", "journal"), ("MV", "moves"), ("LT", "lots"), ("PO", "purchaseOrders"), ("WO", "workOrders"), ("SO", "salesOrders"), ("SH", "shipments")):
        for l in range(LANES):
            n = (e.one("counters", {"_id": f"{kind}/{l}"}) or {"n": 0})["n"]; have = e.db[c].count_documents({"_id": {"$gte": f"{kind}{l}-", "$lt": f"{kind}{l}."}}, session=e.s)
            say(n == have, f"{c}: number {n} was given in lane {l}, but there are {have}")
    for x in e.all("closings", {}): 
        have = e.db.journal.count_documents({"period": x["_id"]}, session=e.s); say(have == x["entries"], f"{x['_id']} was closed with {x['entries']} entries and has {have}")
    return bad

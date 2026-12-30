"""The business: each function is one transaction over many collections."""
import datetime as dt
from decimal import Decimal as D
from pymongo import DeleteOne, InsertOne, UpdateOne
from base import *
from setup import INV

def day(n): return dt.timedelta(days=n)

# -- purchasing

def order_goods(e):
    r = e.rng; s = e.pick("suppliers", {}, among=12)
    if not s["prices"]: raise Refused("no prices")
    lines = []
    for p in r.sample(s["prices"], min(len(s["prices"]), r.randrange(1, 6))):
        q = r.randrange(20, 400); price = [b["price"] for b in p["breaks"] if q >= b["from"]][-1]
        lines.append({"ln": len(lines) + 1, "item": p["item"], "qty": dec(q), "got": dec(0), "price": price})
    no = e.number("PO")
    e.db.purchaseOrders.insert_one({"_id": no, "supplier": s["_id"], "status": "open", "at": e.today, "due": e.today + day(r.randrange(2, 20)), "lines": lines, "hist": [{"s": "open", "at": e.today}]}, session=e.s)
    return no

def new_lot(e, item, wh, q, value, src, made=None):
    it = e.one("items", {"_id": item}); no = e.number("LT")
    lot = {"_id": no, "item": item, "kind": it["kind"], "wh": wh, "bin": f"{e.rng.choice('ABC')}{e.rng.randrange(20)}", "qty": dec(q), "reserved": dec(0), "value": dec(value), "status": "ok", "src": src, "at": e.today,
        "expiry": e.today + day(e.rng.randrange(60, 400)) if e.rng.random() < 0.7 else None, "kg": it["kg"], **({"made": made} if made else {})}
    e.db.lots.insert_one(lot, session=e.s)
    return lot

def receive_goods(e):
    """Part or all of an order arrives: lots, stock ledger, the order's lines by arrayFilters, and the journal."""
    r = e.rng; po = e.pick("purchaseOrders", {"status": {"$in": ["open", "part"]}}, sort=(("status", 1), ("due", 1), ("_id", 1)))
    if not po: raise Refused("no order")
    total, got, no = D(0), [], e.number("GR")
    for l in po["lines"]:
        left = num(l["qty"]) - num(l["got"])
        if left <= 0: continue
        q = left if r.random() < 0.6 else qty3(left * D(r.randrange(1, 100)) / 100)
        if q <= 0: continue
        v = money(q * num(l["price"])); lot = new_lot(e, l["item"], r.choice(["MAIN", "EAST", "PORT"]), q, v, no)
        e.move("receipt", lot, q, v, no); total += v; got.append({"ln": l["ln"], "lot": lot["_id"], "qty": dec(q), "value": dec(v)})
        e.db.purchaseOrders.update_one({"_id": po["_id"]}, {"$inc": {"lines.$[l].got": dec(q)}, "$push": {"lines.$[l].lots": {"$each": [lot["_id"]], "$slice": -5}}}, array_filters=[{"l.ln": l["ln"]}], session=e.s)
    done = e.db.purchaseOrders.find_one_and_update({"_id": po["_id"]}, [{"$set": {"status": {"$cond": [{"$allElementsTrue": {"$map": {"input": "$lines", "in": {"$gte": ["$$this.got", "$$this.qty"]}}}}, "received", "part"]},
        "hist": {"$concatArrays": ["$hist", [{"s": "receipt", "at": e.today, "no": no}]]}}}], return_document=True, session=e.s)
    e.db.receipts.insert_one({"_id": no, "po": po["_id"], "supplier": po["supplier"], "at": e.today, "lines": got, "value": dec(total), "invoiced": False}, session=e.s)
    e.post("GR", no, [("1300", "-", total), ("2100", "-", -total)])
    return done["status"]

def book_invoice(e):
    """An invoice for several receipts of one supplier. The price may differ from what was ordered."""
    r = e.rng; g = e.pick("receipts", {"invoiced": False})
    if not g: raise Refused("no receipt")
    all_ = e.all("receipts", {"supplier": g["supplier"], "invoiced": False}, sort=[("_id", 1)], limit=4)
    want = sum((num(x["value"]) for x in all_), D(0)); bill = money(want * D(r.randrange(970, 1040)) / 1000); no = e.number("IV")
    n = e.db.receipts.update_many({"_id": {"$in": [x["_id"] for x in all_]}, "invoiced": False}, {"$set": {"invoiced": no}}, session=e.s).modified_count
    if n != len(all_): raise AssertionError("a receipt changed inside a snapshot")
    terms = e.one("suppliers", {"_id": g["supplier"]}, {"terms": 1})["terms"]
    e.db.invoices.insert_one({"_id": no, "ext": f"X{no}", "supplier": g["supplier"], "at": e.today, "due": e.today + day(terms), "amount": dec(bill), "paid": dec(0), "status": "open", "receipts": [x["_id"] for x in all_]}, session=e.s)
    e.post("IV", no, [("2100", "-", want), ("5100", "PUR", bill - want), ("2000", "-", -bill)])
    return n

def pay(e):
    """A payment run: the oldest invoices of a supplier, the last one in part."""
    r = e.rng; first = e.pick("invoices", {"status": "open"}, sort=(("due", 1), ("_id", 1)))
    if not first: raise Refused("no invoice")
    open_ = e.all("invoices", {"supplier": first["supplier"], "status": "open"}, sort=[("due", 1), ("_id", 1)], limit=5); no = e.number("PA")
    ops, sum_ = [], D(0)
    for i, x in enumerate(open_):
        left = num(x["amount"]) - num(x["paid"]); amt = left if i < len(open_) - 1 or r.random() < 0.5 else money(left / 2)
        if amt <= 0: continue
        sum_ += amt
        ops.append(UpdateOne({"_id": x["_id"], "paid": x["paid"]}, [{"$set": {"paid": {"$add": ["$paid", dec(amt)]}}}, {"$set": {"status": {"$cond": [{"$eq": ["$paid", "$amount"]}, "paid", "open"]}}}]))
    if not ops: raise Refused("nothing to pay")
    if e.db.invoices.bulk_write(ops, ordered=False, session=e.s).matched_count != len(ops): raise AssertionError("an invoice changed inside a snapshot")
    e.db.payments.insert_one({"_id": no, "supplier": first["supplier"], "at": e.today, "amount": dec(sum_), "for": [x["_id"] for x in open_]}, session=e.s)
    e.post("PA", no, [("2000", "-", sum_), ("1000", "-", -sum_)])
    return len(ops)

# -- stock

def take(e, lot, q, kind, ref):
    """Takes from a lot; what is left keeps its share of the value, the last piece takes the rest."""
    have, val = num(lot["qty"]), num(lot["value"]); v = val if q == have else money(val * q / have)
    u = e.db.lots.update_one({"_id": lot["_id"], "qty": lot["qty"], "value": lot["value"]}, [{"$set": {"qty": {"$subtract": ["$qty", dec(q)]}, "value": {"$subtract": ["$value", dec(v)]}}},
        {"$set": {"status": {"$cond": [{"$eq": ["$qty", 0]}, "empty", "$status"]}, "used": e.today}}], session=e.s)
    if u.modified_count != 1: raise AssertionError(f"lot {lot['_id']} changed inside a snapshot")
    e.move(kind, lot, -q, -v, ref)
    return v

def free_lots(e, item, need):
    """First expired, first out, from what nobody reserved."""
    out = []
    for l in e.db.lots.find({"item": item, "status": "ok", "$expr": {"$gt": ["$qty", "$reserved"]}}, session=e.s).sort([("expiry", 1), ("_id", 1)]):
        q = min(need, num(l["qty"]) - num(l["reserved"])); out.append((l, q)); need -= q
        if need <= 0: return out
    return None

def transfer(e):
    r = e.rng; l = e.pick("lots", {"status": "ok", "reserved": dec(0), "qty": {"$gt": 1}}, among=40)
    if not l: raise Refused("no lot")
    q = qty3(num(l["qty"]) * D(r.randrange(10, 101)) / 100); no = e.number("TR"); to = r.choice([w for w in ("MAIN", "EAST", "PORT") if w != l["wh"]])
    v = take(e, l, q, "out", no); n = new_lot(e, l["item"], to, q, v, no, [{"lot": l["_id"], "qty": dec(q)}]); e.move("in", n, q, v, no)
    return to

def count_stock(e):
    """A cycle count of one item in one place finds a little more or less."""
    r = e.rng; l = e.pick("lots", {"status": {"$in": ["ok", "hold"]}, "wh": r.choice(["MAIN", "EAST"])}, among=40)
    if not l: raise Refused("no lot")
    no, have = e.number("CC"), num(l["qty"]); off = qty3(have * D(r.randrange(-30, 31)) / 1000)
    if off == 0: return e.db.lots.update_one({"_id": l["_id"]}, {"$currentDate": {}, "$set": {"counted": e.today}}, session=e.s).modified_count
    if have + off < num(l["reserved"]): raise Refused("reserved")
    v = money(num(l["value"]) * off / have)
    e.db.lots.update_one({"_id": l["_id"]}, {"$inc": {"qty": dec(off), "value": dec(v)}, "$set": {"counted": e.today}, "$bit": {"flags": {"or": 4}}}, session=e.s)
    e.move("count", l, off, v, no); e.post("CC", no, [(INV[l["kind"]], "-", v), ("5300", l["wh"], -v)])
    return str(off)

def scrap(e):
    r = e.rng; l = e.pick("lots", {"status": "ok", "reserved": dec(0), "qty": {"$gt": 5}}, sort=(("expiry", -1), ("_id", 1)), among=30)
    if not l: raise Refused("no lot")
    no = e.number("SC"); v = take(e, l, qty3(num(l["qty"]) / 20), "scrap", no)
    e.post("SC", no, [("5400", l["wh"], v), (INV[l["kind"]], "-", -v)])
    e.db.audit.insert_one({"_id": no, "what": "scrap", "lot": l["_id"], "by": e.who, "at": e.today}, session=e.s)
    return str(v)

# -- production

def plan_order(e, item=None, q=None):
    r = e.rng; b = e.one("boms", {"item": item, "rev": "A"}) if item else e.pick("boms", {"to": None}, among=50)
    q = D(q or r.randrange(1, 20)); no = e.number("WO"); need = {}
    for l in b["lines"]: need[l["child"]] = need.get(l["child"], D(0)) + qty3(num(l["qty"]) * q * (1 + D(str(l["scrap"]))))
    e.db.workOrders.insert_one({"_id": no, "item": b["item"], "qty": dec(q), "status": "planned", "at": e.today, "due": e.today + day(r.randrange(3, 30)), "components": [{"item": k, "need": dec(v), "issued": dec(0), "res": []} for k, v in need.items()],
        "ops": [{**o, "done": False} for o in b["ops"]], "cost": {"mat": dec(0), "lab": dec(0), "ovh": dec(0)}}, session=e.s)
    return no

def reserve(e):
    """All components of an order or none."""
    w = e.pick("workOrders", {"status": "planned"}, among=30)
    if not w: raise Refused("no order")
    for i, c in enumerate(w["components"]):
        lots = free_lots(e, c["item"], num(c["need"]))
        if lots is None: raise Refused("short")
        for l, q in lots:
            e.db.lots.update_one({"_id": l["_id"]}, {"$inc": {"reserved": dec(q)}}, session=e.s)
        e.db.workOrders.update_one({"_id": w["_id"], "components.item": c["item"]}, {"$set": {"components.$.res": [{"lot": l["_id"], "qty": dec(q)} for l, q in lots]}}, session=e.s)
    e.db.workOrders.update_one({"_id": w["_id"]}, {"$set": {"status": "released"}, "$push": {"hist": {"$each": [{"s": "released", "at": e.today}], "$position": 0}}}, session=e.s)
    return len(w["components"])

def issue(e):
    w = e.pick("workOrders", {"status": "released"})
    if not w: raise Refused("no order")
    by, total, made = {}, D(0), []
    for c in w["components"]:
        for x in c["res"]:
            q = num(x["qty"]); l = e.db.lots.find_one_and_update({"_id": x["lot"], "reserved": {"$gte": x["qty"]}}, {"$inc": {"reserved": dec(-q)}}, return_document=True, session=e.s)
            if not l: raise AssertionError(f"reservation of {w['_id']} on {x['lot']} is gone")
            v = take(e, l, q, "issue", w["_id"]); total += v; by[INV[l["kind"]]] = by.get(INV[l["kind"]], D(0)) + v; made.append({"lot": l["_id"], "qty": x["qty"]})
    e.db.workOrders.update_one({"_id": w["_id"]}, [{"$set": {"status": "wip", "cost.mat": {"$add": ["$cost.mat", dec(total)]}, "used": made, "components": {"$map": {"input": "$components", "as": "c", "in": {"$mergeObjects": ["$$c", {"issued": "$$c.need", "res": []}]}}}}}], session=e.s)
    e.post("WI", w["_id"], [("1400", "-", total)] + [(a, "-", -v) for a, v in sorted(by.items())])
    return len(made)

def work(e):
    """Hours on the next operation of an order."""
    w = e.pick("workOrders", {"status": "wip", "ops": {"$elemMatch": {"done": False}}})
    if not w: raise Refused("no order")
    o = next(o for o in w["ops"] if not o["done"]); c = e.one("workCentres", {"_id": o["wc"]})
    mins = o["setup"] + o["run"] * float(num(w["qty"])); lab = money(D(str(mins)) / 60 * num(c["rate"])); ovh = money(lab * D(str(c["ovh"])))
    e.db.workOrders.update_one({"_id": w["_id"], "ops": {"$elemMatch": {"seq": o["seq"], "done": False}}}, {"$set": {"ops.$.done": True, "ops.$.mins": mins, "ops.$.at": e.today}, "$inc": {"cost.lab": dec(lab), "cost.ovh": dec(ovh)}}, session=e.s)
    e.post("LB", w["_id"], [("1400", "-", lab + ovh), ("6000", o["wc"], -lab), ("6100", o["wc"], -ovh)])
    return o["seq"]

def finish(e):
    """The order becomes a lot that remembers what it was made of; what differs from the standard is a variance."""
    w = e.pick("workOrders", {"status": "wip", "ops.done": {"$ne": False}})
    if not w: raise Refused("no order")
    it = e.one("items", {"_id": w["item"]}); q = num(w["qty"]); wip = sum((num(v) for v in w["cost"].values()), D(0)); std = money(q * num(it["std"]))
    lot = new_lot(e, w["item"], "MAIN", q, std, w["_id"], w["used"]); e.move("make", lot, q, std, w["_id"])
    e.db.workOrders.update_one({"_id": w["_id"]}, {"$set": {"status": "done", "lot": lot["_id"], "finished": e.today}, "$unset": {"used": ""}, "$rename": {"at": "created"}}, session=e.s)
    e.post("WF", w["_id"], [(INV[it["kind"]], "-", std), ("5200", w["item"][:3], wip - std), ("1400", "-", -wip)])
    return str(std)

# -- sales

def sell(e):
    r = e.rng; c = e.pick("customers", {}, among=20); fg = e.all("items", {"kind": "fg"}, sort=[("_id", 1)]); no = e.number("SO")
    lines = [{"ln": i + 1, "item": x["_id"], "qty": dec(r.randrange(1, 12)), "price": dec(money(num(x["std"]) * D(r.randrange(120, 200)) / 100)), "sent": dec(0)} for i, x in enumerate(r.sample(fg, r.randrange(1, 4)))]
    e.db.salesOrders.insert_one({"_id": no, "customer": c["_id"], "status": "open", "at": e.today, "due": e.today + day(r.randrange(1, 25)), "lines": lines}, session=e.s)
    return no

def ship(e):
    o = e.pick("salesOrders", {"status": "open"}, among=30)
    if not o: raise Refused("no order")
    no, cogs, rev, used = e.number("SH"), D(0), D(0), []
    for l in o["lines"]:
        lots = free_lots(e, l["item"], num(l["qty"]))
        if lots is None: raise Refused("short")
        for x, q in lots: cogs += take(e, x, q, "ship", no); used.append({"lot": x["_id"], "item": l["item"], "qty": dec(q)})
        rev += money(num(l["qty"]) * num(l["price"]))
    c = e.db.customers.find_one_and_update({"_id": o["customer"]}, {"$inc": {"open": dec(rev)}}, return_document=True, session=e.s)
    if num(c["open"]) > num(c["limit"]): raise Refused("credit limit")
    e.db.salesOrders.update_one({"_id": o["_id"]}, {"$set": {"status": "sent", "lines.$[].done": True, "sentAt": e.today}}, session=e.s)
    e.db.shipments.insert_one({"_id": no, "order": o["_id"], "customer": o["customer"], "at": e.today, "lots": used, "revenue": dec(rev), "cogs": dec(cogs)}, session=e.s)
    e.post("SH", no, [("1100", "-", rev), ("4000", c["region"], -rev), ("5000", c["region"], cogs), ("1320", "-", -cogs)])
    return str(rev)

def collect(e):
    c = e.pick("customers", {"open": {"$gt": 0}}, among=8)
    if not c: raise Refused("nobody owes")
    v = num(c["open"]) if e.rng.random() < 0.5 else money(num(c["open"]) / 2); no = e.number("RC")
    if v <= 0: raise Refused("nobody owes")
    e.db.customers.update_one({"_id": c["_id"]}, {"$inc": {"open": dec(-v)}}, session=e.s)
    e.db.payments.insert_one({"_id": no, "customer": c["_id"], "at": e.today, "amount": dec(v)}, session=e.s)
    e.post("RC", no, [("1000", "-", v), ("1100", "-", -v)])
    return str(v)

# -- planning

def mrp(e):
    """Net needs of all items from sales, production, purchases and stock, in one statement in one snapshot; then orders for what is short."""
    def demand(coll, status, field, q): return {"$lookup": {"from": coll, "localField": "_id", "foreignField": f"{field}.item", "let": {"i": "$_id"}, "as": f"d_{coll}", "pipeline": [{"$match": {"status": status}}, {"$unwind": f"${field}"},
        {"$match": {"$expr": {"$eq": [f"${field}.item", "$$i"]}}}, {"$group": {"_id": None, "need": {"$sum": f"${field}.{q}"}, "first": {"$min": "$due"}}}]}}
    rows = e.agg("items", [demand("salesOrders", "open", "lines", "qty"), demand("workOrders", "planned", "components", "need"), {"$set": {"d": {"$concatArrays": ["$d_salesOrders", "$d_workOrders"]}}}, {"$match": {"d": {"$ne": []}}},
        {"$project": {"need": {"$sum": "$d.need"}, "first": {"$min": "$d.first"}}},
        {"$lookup": {"from": "lots", "localField": "_id", "foreignField": "item", "pipeline": [{"$match": {"status": "ok"}}, {"$group": {"_id": None, "free": {"$sum": {"$subtract": ["$qty", "$reserved"]}}}}], "as": "st"}},
        {"$lookup": {"from": "purchaseOrders", "let": {"i": "$_id"}, "pipeline": [{"$match": {"status": {"$in": ["open", "part"]}, "$expr": {"$in": ["$$i", "$lines.item"]}}}, {"$unwind": "$lines"}, {"$match": {"$expr": {"$eq": ["$lines.item", "$$i"]}}},
            {"$group": {"_id": None, "q": {"$sum": {"$subtract": ["$lines.qty", "$lines.got"]}}}}], "as": "po"}},
        {"$lookup": {"from": "workOrders", "localField": "_id", "foreignField": "item", "pipeline": [{"$match": {"status": {"$ne": "done"}}}, {"$group": {"_id": None, "q": {"$sum": "$qty"}}}], "as": "wo"}},
        {"$lookup": {"from": "items", "localField": "_id", "foreignField": "_id", "as": "it"}}, {"$unwind": "$it"},
        {"$set": {"short": {"$subtract": [{"$add": ["$need", "$it.safety"]}, {"$add": [{"$ifNull": [{"$first": "$st.free"}, 0]}, {"$ifNull": [{"$first": "$po.q"}, 0]}, {"$ifNull": [{"$first": "$wo.q"}, 0]}]}]}, "kind": "$it.kind", "start": {"$dateSubtract": {"startDate": "$first", "unit": "day", "amount": "$it.lead"}}}},
        {"$match": {"short": {"$gt": 0}}}, {"$project": {"need": 1, "short": 1, "kind": 1, "start": 1}}, {"$sort": {"start": 1, "_id": 1}}])
    e.db.plan.delete_many({}, session=e.s); n = 0
    if rows: e.db.plan.insert_many(rows, session=e.s)
    for x in rows[:12]:
        if x["kind"] == "raw":
            s = e.one("suppliers", {"prices.item": x["_id"]}, {"prices.$": 1}, sort=[("_id", 1)])
            if s: e.db.purchaseOrders.insert_one({"_id": e.number("PO"), "supplier": s["_id"], "status": "open", "at": e.today, "due": e.today + day(3), "mrp": True, "hist": [],
                "lines": [{"ln": 1, "item": x["_id"], "qty": dec(qty3(num(x["short"])) + 50), "got": dec(0), "price": s["prices"][0]["breaks"][0]["price"]}]}, session=e.s); n += 1
        else: plan_order(e, x["_id"], int(num(x["short"])) % 40 + 1); n += 1
    return n

def rollup(e):
    """New standard costs from the bottom up, for every level a write that the next level reads in the same transaction."""
    for lvl in range(1, 5):
        cost = e.agg("items", [{"$match": {"level": lvl}}, {"$lookup": {"from": "bomEdges", "localField": "_id", "foreignField": "parent", "as": "b"}}, {"$unwind": "$b"},
            {"$lookup": {"from": "items", "localField": "b.child", "foreignField": "_id", "as": "c"}}, {"$unwind": "$c"},
            {"$group": {"_id": "$_id", "mat": {"$sum": {"$multiply": ["$b.qty", "$c.std", {"$add": [1, {"$toDecimal": "$b.scrap"}]}]}}}}, {"$sort": {"_id": 1}}])
        e.db.items.bulk_write([UpdateOne({"_id": c["_id"]}, {"$set": {"std": dec((num(c["mat"]) + D(lvl)).quantize(D("0.0001")))}, "$inc": {"rolls": 1}}) for c in cost], session=e.s)
    return [str(x["std"]) for x in e.all("items", {"kind": "fg"}, {"std": 1}, sort=[("_id", 1)])]

# -- closing

def close(e, per):
    """Closes a period beside live postings: shuts all lanes, checks journal against balances, carries results to retained earnings."""
    n = e.db.periodLocks.update_many({"_id": {"$gte": f"{per}/", "$lt": f"{per}0"}, "open": True}, {"$set": {"open": False}}, session=e.s).modified_count
    if n != LANES: raise Refused("closed already")
    a = e.agg("journal", [{"$match": {"period": per}}, {"$unwind": "$lines"}, {"$group": {"_id": "$lines.acct", "dr": {"$sum": "$lines.dr"}, "cr": {"$sum": "$lines.cr"}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}])
    b = e.agg("balances", [{"$match": {"_id.period": per}}, {"$group": {"_id": "$_id.acct", "dr": {"$sum": "$dr"}, "cr": {"$sum": "$cr"}, "n": {"$sum": "$n"}}}, {"$sort": {"_id": 1}}])
    if [(x["_id"], num(x["dr"]), num(x["cr"]), x["n"]) for x in a] != [(x["_id"], num(x["dr"]), num(x["cr"]), x["n"]) for x in b]: raise AssertionError(f"{per}: journal and balances differ: {a} {b}")
    if sum((num(x["dr"]) - num(x["cr"]) for x in a), D(0)) != 0: raise AssertionError(f"{per} does not balance")
    entries = e.db.journal.count_documents({"period": per}, session=e.s)
    if entries != sum(x["n"] for x in e.all("periodLocks", {"_id": {"$regex": f"^{per}/"}})): raise AssertionError(f"{per}: postings and entries differ")
    result = sum((num(x["dr"]) - num(x["cr"]) for x in a if x["_id"] >= "4"), D(0))
    e.db.closings.insert_one({"_id": per, "entries": entries, "result": dec(result), "accounts": a, "stock": e.agg("lots", [{"$group": {"_id": "$kind", "value": {"$sum": "$value"}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}])}, session=e.s)
    e.db.periods.update_one({"_id": per}, {"$set": {"status": "closed", "entries": entries}}, session=e.s)
    return entries, str(result)

DAILY = [(order_goods, 8), (receive_goods, 14), (book_invoice, 7), (pay, 5), (transfer, 6), (count_stock, 5), (scrap, 2), (plan_order, 8), (reserve, 14), (issue, 12), (work, 22), (finish, 10), (sell, 7), (ship, 9), (collect, 4), (mrp, 1), (rollup, 1)]

def opening(e, items):
    """Stock on the first day, against retained earnings."""
    by = {}
    for it in items:
        q = D(e.rng.randrange(40, 900)); v = money(q * num(it["std"])); lot = new_lot(e, it["_id"], e.rng.choice(["MAIN", "EAST"]), q, v, "OPEN"); e.move("open", lot, q, v, "OPEN"); by[it["kind"]] = by.get(it["kind"], D(0)) + v
    e.post("OP", "OPEN", [(INV[k], "-", v) for k, v in by.items()] + [("3000", "-", -sum(by.values()))])

def open_books(e):
    items = list(e.db.items.find().sort("_id", 1))
    for n in range(0, len(items), 15): e.lane = n // 15 % LANES; e.txn(opening, e, items[n:n + 15])

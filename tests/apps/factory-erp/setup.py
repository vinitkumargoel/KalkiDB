"""Collections with rules, indexes, and the factory's master data: items, multi-level bills of materials, routings, warehouses, partners."""
import datetime as dt
from decimal import Decimal as D
from bson import Int64
from pymongo import ASCENDING, DESCENDING, IndexModel
from base import *

INV = {"raw": "1300", "sub": "1310", "fg": "1320"}
ACCOUNTS = {"1000": "Bank", "1100": "Receivables", "1300": "Raw materials", "1310": "Semi-finished", "1320": "Finished goods", "1400": "Work in progress", "2000": "Payables",
    "2100": "Goods received, not invoiced", "4000": "Sales", "5000": "Cost of goods sold", "5100": "Purchase price variance", "5200": "Production variance", "5300": "Stock adjustments",
    "5400": "Scrap", "6000": "Labour absorbed", "6100": "Overhead absorbed", "3000": "Retained earnings"}

def schema(db):
    q = {"bsonType": "decimal"}
    db.create_collection("lots", validator={"$and": [{"$jsonSchema": {"bsonType": "object", "required": ["item", "wh", "qty", "reserved", "value"], "properties": {
        "qty": q, "reserved": q, "value": q, "status": {"enum": ["ok", "hold", "empty"]}}}}, {"$expr": {"$and": [{"$gte": ["$qty", 0]}, {"$gte": ["$reserved", 0]}, {"$lte": ["$reserved", "$qty"]}]}}]})
    db.create_collection("journal", validator={"$expr": {"$eq": [{"$sum": "$lines.dr"}, {"$sum": "$lines.cr"}]}})
    db.create_collection("workOrders", changeStreamPreAndPostImages={"enabled": True})
    db.create_collection("items", collation={"locale": "en", "strength": 2})
    for c in ("moves", "balances", "purchaseOrders", "salesOrders", "receipts", "invoices", "payments", "plan", "shipments", "counters", "periodLocks", "periods", "closings", "audit", "bomEdges", "boms", "suppliers", "customers", "warehouses", "workCentres"): db.create_collection(c)
    db.lots.create_indexes([IndexModel([("item", 1), ("status", 1), ("expiry", 1), ("_id", 1)]), IndexModel([("wh", 1), ("item", 1)], partialFilterExpression={"status": "ok"}), IndexModel([("made.lot", 1)])])
    db.moves.create_indexes([IndexModel([("item", 1), ("at", 1), ("_id", 1)]), IndexModel([("lot", 1)]), IndexModel([("ref", 1)]), IndexModel([("period", 1), ("kind", 1)])])
    db.journal.create_indexes([IndexModel([("period", 1), ("lines.acct", 1)]), IndexModel([("ref", 1)]), IndexModel([("lane", 1), ("_id", -1)])])
    db.purchaseOrders.create_indexes([IndexModel([("status", 1), ("due", 1)]), IndexModel([("supplier", 1), ("_id", 1)]), IndexModel([("lines.item", 1), ("status", 1)])])
    db.workOrders.create_indexes([IndexModel([("status", 1), ("_id", 1)]), IndexModel([("components.item", 1)]), IndexModel([("item", 1), ("due", 1)])])
    db.salesOrders.create_indexes([IndexModel([("status", 1), ("_id", 1)]), IndexModel([("customer", 1), ("due", DESCENDING)]), IndexModel([("lines.item", 1)])])
    db.invoices.create_indexes([IndexModel([("supplier", 1), ("ext", 1)], unique=True), IndexModel([("status", 1), ("due", 1)])])
    db.bomEdges.create_indexes([IndexModel([("parent", 1), ("child", 1)], unique=True), IndexModel([("child", 1)])])
    db.items.create_indexes([IndexModel([("name", "text"), ("notes", "text")], collation={"locale": "simple"}), IndexModel([("attrs.$**", 1)]), IndexModel([("kind", 1), ("planner", 1)])])
    db.shipments.create_indexes([IndexModel([("lots.lot", 1)]), IndexModel([("order", 1)])])
    db.payments.create_indexes([IndexModel([("ref", 1)])])
    db.create_collection("stockByItem", viewOn="lots", pipeline=[{"$match": {"status": {"$ne": "empty"}}}, {"$group": {"_id": "$item", "qty": {"$sum": "$qty"}, "free": {"$sum": {"$subtract": ["$qty", "$reserved"]}}, "value": {"$sum": "$value"}, "lots": {"$sum": 1}}}])

def master(e, raw=60, sub=36, fg=14):
    r, db = e.rng, e.db
    names = ["bracket", "Housing", "gear", "Shaft", "sensor", "Valve", "motor", "Panel", "bearing", "seal", "Rotor", "clamp"]
    items, boms, edges = [], [], []
    def item(i, kind, lvl):
        std = D(r.randrange(50, 9000)) / 100
        items.append({"_id": i, "kind": kind, "level": lvl, "name": f"{r.choice(names)} {r.choice(names)} {i[-3:]}", "notes": " ".join(r.sample(names, 3)), "std": dec(std), "lead": r.randrange(1, 15), "lot": r.choice([1, 5, 10, 25]),
            "safety": dec(r.randrange(0, 40)), "planner": r.choice(["ann", "Bob", "cy", None]), "kg": round(r.random() * 5, 3), "attrs": {"colour": r.choice(["red", "blue", 7]), "rohs": r.random() < 0.5, **({"grade": r.randrange(1, 5)} if r.random() < 0.6 else {})},
            "tags": r.sample(["A", "B", "C", "hazard", "import"], r.randrange(0, 4))})
        return i
    levels = [[item(f"RAW{n:03}", "raw", 0) for n in range(raw)]]
    for l in range(1, 4): levels.append([item(f"SUB{l}{n:02}", "sub", l) for n in range(sub // 3)])
    levels.append([item(f"FG{n:03}", "fg", 4) for n in range(fg)])
    for l in range(1, 5):
        for p in levels[l]:
            kids = {r.choice(levels[l - 1])} | {r.choice(levels[r.randrange(0, l)]) for _ in range(r.randrange(1, 4))}
            lines = [{"child": k, "qty": dec(D(r.randrange(250, 3000)) / 1000), "scrap": r.choice([0, 0.02, 0.05]), "op": 10 * r.randrange(1, 3)} for k in sorted(kids)]
            boms.append({"_id": f"{p}/A", "item": p, "rev": "A", "from": T0, "to": None, "lines": lines, "ops": [{"seq": s * 10, "wc": f"WC{r.randrange(6)}", "setup": r.randrange(5, 60), "run": round(r.random() * 8, 2)} for s in range(1, r.randrange(2, 5))]})
            edges += [{"_id": Int64(len(edges) + i), "parent": p, "child": x["child"], "qty": x["qty"], "scrap": x["scrap"]} for i, x in enumerate(lines)]
    db.items.insert_many(items); db.boms.insert_many(boms); db.bomEdges.insert_many(edges)
    db.warehouses.insert_many([{"_id": w, "plant": p, "loc": {"type": "Point", "coordinates": [x, y]}} for w, p, x, y in (("MAIN", 1, 8.5, 47.3), ("EAST", 1, 9.4, 47.4), ("PORT", 2, 4.4, 51.9))])
    db.workCentres.insert_many([{"_id": f"WC{n}", "rate": dec(D(r.randrange(3000, 9000)) / 100), "ovh": 0.1 * (n + 1), "hours": 8 + n % 3} for n in range(6)])
    db.suppliers.insert_many([{"_id": f"S{n:02}", "name": f"Supplier {n}", "terms": r.choice([14, 30, 60]), "country": r.choice(["CH", "DE", "IN", "US"]),
        "prices": [{"item": f"RAW{k:03}", "breaks": [{"from": 0, "price": dec(D(r.randrange(100, 9000)) / 100)}, {"from": 100, "price": dec(D(r.randrange(80, 8000)) / 100)}]} for k in range(raw) if r.random() < 0.4]} for n in range(12)])
    db.customers.insert_many([{"_id": f"C{n:02}", "name": f"Kunde {n}", "region": r.choice(["north", "south", "EU"]), "limit": dec(r.randrange(10000, 900000)), "open": dec(0)} for n in range(20)])
    db.periods.insert_many([{"_id": p, "status": "open"} for p in PERIODS])
    db.periodLocks.insert_many([{"_id": f"{p}/{l}", "open": True, "n": 0} for p in PERIODS for l in range(LANES)])

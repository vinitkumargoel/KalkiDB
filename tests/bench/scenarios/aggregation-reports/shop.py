"""The shop's data, its reports, its indexes and its writes: the same for both servers."""
import bson, datetime as D, os, random
from bson import Decimal128
from decimal import Decimal
ORDERS, CUSTOMERS, PRODUCTS = 1_000_000, 100_000, 5_000
START, END = D.datetime(2024, 12, 1), D.datetime(2026, 12, 1); SPAN = (END - START).total_seconds()
COUNTRIES = ["US","DE","GB","FR","IN","BR","CA","AU","ES","IT","NL","SE","PL","JP","MX","CH","AT","BE","DK","NO"]
CW = [24,12,11,8,8,6,5,4,4,4,3,2,2,2,1.5,1,1,.6,.5,.4]
CHANNELS = ["web","ios","android","store","marketplace"]; PAY = ["card","paypal","invoice","wallet","giftcard"]
CATS = ["books","garden","kitchen","toys","sports","beauty","audio","phones","shoes","jackets","lamps","bikes","food","pets","office"]
SEG = ["new","regular","loyal","vip","business"]
def price(p): return round(3 + (p * 7919 % 24000) / 100, 2)
def order(R, i, when):
    items = []
    for _ in range(R.choices([1,2,3,4,6], [40,28,17,10,5])[0]):
        p = int(PRODUCTS * R.random() ** 2.2); items.append({"product": p, "qty": R.choices([1,2,3,5], [75,15,7,3])[0], "price": price(p)})
    total = round(sum(x["qty"] * x["price"] for x in items), 2); age = (END - when).days
    status = R.choices(["delivered","cancelled","returned"], [90,6,4])[0] if age > 14 else R.choices(["pending","paid","shipped","delivered","cancelled"], [12,20,35,28,5])[0]
    o = {"_id": i, "customer": int(CUSTOMERS * R.random() ** 1.6), "created": when, "status": status, "country": R.choices(COUNTRIES, CW)[0], "channel": R.choices(CHANNELS, [45,20,20,10,5])[0],
         "payment": R.choices(PAY, [55,22,10,10,3])[0], "items": items, "total": total, "tax": Decimal128(str((Decimal(str(total)) * Decimal("0.19")).quantize(Decimal("0.01")))),
         "shipping": {"method": R.choices(["standard","express","pickup"], [70,20,10])[0], "cost": R.choice([0, 3.9, 4.9, 9.9]), "address": {"city": f"city{int(2000 * R.random() ** 2)}", "zip": str(10000 + R.randrange(90000)), "street": f"{R.randrange(300)} Example Street"}}}
    if status in ("delivered", "returned"): o["delivered"] = when + D.timedelta(hours=R.randrange(18, 240))
    if R.random() < .15: o["coupon"] = f"SAVE{R.choice([5,10,15,20])}"
    return o
def generate(folder):
    R = random.Random(7)
    with open(folder + "/orders.bson", "wb") as f:
        for i in range(ORDERS): f.write(bson.encode(order(R, i, (START + D.timedelta(seconds=SPAN * ((i + R.random()) / ORDERS) ** .75)).replace(microsecond=0))))
    with open(folder + "/customers.bson", "wb") as f:
        for i in range(CUSTOMERS): f.write(bson.encode({"_id": i, "name": f"Customer {i}", "email": f"c{i}@example.com", "segment": R.choices(SEG, [30,40,15,5,10])[0], "country": R.choices(COUNTRIES, CW)[0], "since": START - D.timedelta(days=R.randrange(2000))}))
    with open(folder + "/products.bson", "wb") as f:
        for i in range(PRODUCTS): f.write(bson.encode({"_id": i, "sku": f"SKU-{i:05d}", "name": f"Product {i}", "category": CATS[i * 31 % 15], "price": price(i), "cost": round(price(i) * .6, 2)}))

APP_INDEXES = [[("customer", 1), ("created", -1)], [("created", -1)]]
REPORT_INDEXES = [[("status", 1), ("payment", 1), ("total", 1)], [("created", 1), ("status", 1), ("total", 1), ("country", 1)], [("country", 1), ("channel", 1), ("total", 1)], [("country", 1), ("total", -1), ("_id", 1)],
                  [("total", -1), ("_id", 1)], [("customer", 1), ("total", 1)], [("country", 1), ("channel", 1), ("status", 1), ("created", 1), ("total", 1), ("shipping.cost", 1)], [("channel", 1), ("total", 1)], [("created", 1), ("customer", 1)]]
day = lambda n: END - D.timedelta(days=n)
rev = {"$sum": "$total"}; n = {"$sum": 1}; line = {"$sum": {"$multiply": ["$items.qty", "$items.price"]}}; good = {"$nin": ["cancelled", "returned"]}
trunc = lambda unit: {"$dateTrunc": {"date": "$created", "unit": unit}}
def G(id, **k): return {"$group": {"_id": id, **k}}
S = lambda **k: {"$sort": {("_id" if a == "id" else a): v for a, v in k.items()}}
# name: (kind, pipeline)
REPORTS = {
 "Orders and revenue by status": ("group", [G("$status", n=n, revenue=rev), S(id=1)]),
 "Revenue by month, two years": ("group", [G(trunc("month"), n=n, revenue=rev), S(id=1)]),
 "Revenue by country and channel": ("group", [G({"country": "$country", "channel": "$channel"}, n=n, revenue=rev, average={"$avg": "$total"}), S(id=1)]),
 "Tax by country, exact decimals": ("group", [G("$country", tax={"$sum": "$tax"}), S(id=1)]),
 "Delivery time by country": ("group", [{"$match": {"delivered": {"$exists": True}}}, G("$country", hours={"$avg": {"$dateDiff": {"startDate": "$created", "endDate": "$delivered", "unit": "hour"}}}, n=n), S(id=1)]),
 "Order values in price bands": ("group", [{"$bucket": {"groupBy": "$total", "boundaries": [0, 25, 50, 100, 250, 500, 1000], "default": "more", "output": {"n": n, "revenue": rev}}}]),
 "Median and 95th percentile by channel": ("group", [G("$channel", p={"$percentile": {"input": "$total", "p": [.5, .95], "method": "approximate"}}), S(id=1)]),
 "Revenue by day, last 30 days": ("filter", [{"$match": {"created": {"$gte": day(30), "$lt": END}, "status": good}}, G(trunc("day"), n=n, revenue=rev), S(id=1)]),
 "Average order by payment, delivered only": ("filter", [{"$match": {"status": "delivered"}}, G("$payment", n=n, average={"$avg": "$total"}, largest={"$max": "$total"}), S(id=1)]),
 "Key figures, four conditions": ("filter", [{"$match": {"country": {"$in": ["DE", "AT", "CH"]}, "channel": "web", "status": "delivered", "created": {"$gte": day(365)}}}, G(None, n=n, revenue=rev, average={"$avg": "$total"}, shipping={"$sum": "$shipping.cost"})]),
 "Last 20 orders of one customer": ("filter", [{"$match": {"customer": 4711}}, S(created=-1, id=1), {"$limit": 20}, {"$project": {"created": 1, "status": 1, "total": 1, "lines": {"$size": "$items"}}}]),
 "20 largest orders": ("top", [S(total=-1, id=1), {"$limit": 20}, {"$project": {"total": 1, "country": 1, "customer": 1}}]),
 "20 largest orders of one country": ("top", [{"$match": {"country": "FR"}}, S(total=-1, id=1), {"$limit": 20}, {"$project": {"total": 1, "created": 1, "customer": 1}}]),
 "Top 10 customers, with names": ("join", [G("$customer", n=n, revenue=rev), S(revenue=-1, id=1), {"$limit": 10}, {"$lookup": {"from": "customers", "localField": "_id", "foreignField": "_id", "as": "c"}}, {"$project": {"n": 1, "revenue": 1, "name": {"$first": "$c.name"}}}]),
 "Top 10 products, with names": ("join", [{"$unwind": "$items"}, G("$items.product", sold={"$sum": "$items.qty"}, revenue=line), S(revenue=-1, id=1), {"$limit": 10}, {"$lookup": {"from": "products", "localField": "_id", "foreignField": "_id", "as": "p"}}, {"$project": {"sold": 1, "revenue": 1, "name": {"$first": "$p.name"}}}]),
 "Revenue by category, last 30 days": ("join", [{"$match": {"created": {"$gte": day(30), "$lt": END}}}, {"$unwind": "$items"}, {"$lookup": {"from": "products", "localField": "items.product", "foreignField": "_id", "as": "p"}}, {"$unwind": "$p"}, G("$p.category", sold={"$sum": "$items.qty"}, revenue=line), S(id=1)]),
 "Revenue by customer segment, last 30 days": ("join", [{"$match": {"created": {"$gte": day(30), "$lt": END}}}, {"$lookup": {"from": "customers", "localField": "customer", "foreignField": "_id", "as": "c"}}, {"$unwind": "$c"}, G("$c.segment", n=n, revenue=rev), S(id=1)]),
 "Active customers by month": ("many", [G({"month": trunc("month"), "customer": "$customer"}), G("$_id.month", customers=n), S(id=1)]),
 "How many customers order how often": ("many", [G("$customer", orders=n), G("$orders", customers=n), S(id=1)]),
 "7-day moving average of revenue": ("window", [G(trunc("day"), revenue=rev), {"$setWindowFields": {"sortBy": {"_id": 1}, "output": {"average": {"$avg": "$revenue", "window": {"documents": [-6, 0]}}}}}, S(id=1)]),
 "Top 3 products of each category": ("window", [{"$match": {"created": {"$gte": day(90), "$lt": END}}}, {"$unwind": "$items"}, G("$items.product", revenue=line), {"$lookup": {"from": "products", "localField": "_id", "foreignField": "_id", "as": "p"}}, {"$set": {"category": {"$first": "$p.category"}}}, {"$unset": "p"},
    {"$setWindowFields": {"partitionBy": "$category", "sortBy": {"revenue": -1}, "output": {"place": {"$rank": {}}}}}, {"$match": {"place": {"$lte": 3}}}, S(category=1, place=1, id=1)]),
 "Whole dashboard in one $facet": ("facet", [{"$match": {"created": {"$gte": day(30), "$lt": END}}}, {"$facet": {"status": [G("$status", n=n), S(id=1)], "country": [G("$country", revenue=rev), S(revenue=-1, id=1), {"$limit": 5}], "days": [G(trunc("day"), revenue=rev), S(id=1)], "largest": [S(total=-1, id=1), {"$limit": 5}, {"$project": {"total": 1}}]}}]),
 "Export a month of orders, sorted": ("export", [{"$match": {"created": {"$gte": day(30), "$lt": END}}}, S(total=-1, id=1), {"$project": {"customer": 1, "created": 1, "status": 1, "country": 1, "total": 1}}]),
 "Write daily totals to a collection ($merge)": ("export", [G(trunc("day"), n=n, revenue=rev), {"$merge": {"into": "daily", "whenMatched": "replace"}}]),
}
def run(db, name):
    r = list(db.orders.aggregate(REPORTS[name][1], allowDiskUse=True))
    return r
def answer(db, name):
    r = run(db, name); return list(db.daily.find().sort("_id", 1)) if "$merge" in name else r
def write(R, w, k, i):
    """The i-th write of writer w of k: a new order or a changed status, by turns. No two writers touch the same document."""
    if i % 2 == 0: return ("i", order(R, ORDERS + i // 2 * k + w, END + D.timedelta(seconds=i // 2)))
    t = R.randrange(ORDERS // k) * k + w; return ("u", t, {"$set": {"status": R.choice(["shipped", "delivered", "returned"]), "updated": END + D.timedelta(seconds=i)}})

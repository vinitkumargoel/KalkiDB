"""Loads the same days into both warehouses, step by step, and compares every report and every table.
usage: days.py [--seed 1] [--days 40] [--orders 250]"""
import argparse, time
from compare import *
import warehouse as w
ap = argparse.ArgumentParser(); ap.add_argument("--seed", type=int, default=1); ap.add_argument("--days", type=int, default=40); ap.add_argument("--orders", type=int, default=250); o = ap.parse_args()
P = Pair(f"wh{o.seed}"); S = w.Source(o.seed)
for d in P.dbs: d.client.drop_database(d.name); w.create(d)
TABLES = ["dim_customer", "dim_product", "fact_sales", "agg_daily", "agg_month", "agg_category", "fact_sessions"]
bad = {}
for d in range(o.days):
    cust, prod, lo = S.customer_changes(d), S.product_changes(d), S.order
    orders, events = S.orders(d, o.orders), S.events(d, o.orders // 4)
    P.do("stage", lambda b: [b.stg_customer.insert_many(cust), b.stg_product.insert_many(prod), b.stg_orders.insert_many(orders), b.fact_events.insert_many(events)] and None)
    steps = [("dim_customer", lambda b: w.scd2(b, "stg_customer", "dim_customer", "ck", ["region", "country", "tier", "tags", "limit"], d)), ("dim_product", lambda b: w.scd2(b, "stg_product", "dim_product", "pk", ["price", "attrs"], d)),
        ("load_sales", lambda b: w.load_sales(b, lo, S.order)), ("roll_up", lambda b: w.roll_up(b, lo, S.order))]
    if d % 7 == 3: steps += [steps[0], steps[2], steps[3]]              # a load that is repeated must change nothing
    if d % 5 == 4: steps += [("snapshot_tables", w.snapshot_tables)]
    for n, f in steps: P.do(n, f)
    if d % 5 == 4 or d == o.days - 1:
        for t in TABLES: P.do("table " + t, lambda b: list(b[t].find().sort("_id", 1)))
        for n, (c, p, order) in w.reports(d).items(): P.do(n, lambda b: list(b[c].aggregate(p)), order)
print(f"seed {o.seed}: {P.n} answers compared, {len(P.diffs)} differ;", {t: P.dbs[1][t].estimated_document_count() for t in TABLES + ["fact_events"]})
print("slowest beside MongoDB:", sorted(((round(sum(y for _, y in v) / sum(x for x, _ in v), 2), n, round(sum(y for _, y in v) * 1000 / len(v))) for n, v in P.times.items()), reverse=True)[:14])

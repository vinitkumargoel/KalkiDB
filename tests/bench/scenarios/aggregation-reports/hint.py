"""Would MongoDB be faster if told to read a covering index?"""
import sys; sys.argv=["x","/dev/null","9","mongodb"]
import shop, statistics
from round import *
c=load(shop.APP_INDEXES+shop.REPORT_INDEXES); db=c.shop
for q,h in {"Orders and revenue by status":"status_1_payment_1_total_1","Revenue by month, two years":"created_1_status_1_total_1_country_1","Revenue by country and channel":"country_1_channel_1_total_1","Top 10 customers, with names":"customer_1_total_1","Median and 95th percentile by channel":"channel_1_total_1","Revenue by day, last 30 days":"created_1_status_1_total_1_country_1","Order values in price bands":"total_-1__id_1","How many customers order how often":"customer_1_total_1","Export a month of orders, sorted":"created_-1"}.items():
    f=lambda **k: statistics.median([ms(lambda:list(db.orders.aggregate(shop.REPORTS[q][1],**k)))[0] for _ in range(6)][1:])
    print(q, "chosen", round(f(),1), "hinted", h, round(f(hint=h),1),flush=True)
sh("docker","rm","-f",NAME)

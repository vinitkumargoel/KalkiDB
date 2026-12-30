"""A statement that is refused in a transaction, through a router: MongoDB gives the transaction up, KalkiDB commits the rest.
usage: refused_statement.py <mongos port> <kalki router port>"""
import sys
from pymongo import MongoClient
for n,p in (('MongoDB',int(sys.argv[1])),('KalkiDB',int(sys.argv[2]))):
    c=MongoClient('127.0.0.1',p); d=c.shop; d.orders.drop(); d.old.drop(); d.orders.insert_one({'_id':0}); d.old.insert_one({'_id':0})
    with c.start_session() as s:
        s.start_transaction(); d.orders.insert_one({'_id':1},session=s)
        try: list(d.orders.aggregate([{'$unionWith':'old'}],session=s))
        except Exception as e: print(n,'refused',e.code)
        try: s.commit_transaction(); print('commit ok')
        except Exception as e: print('commit',e.code)
    print(n,'orders',d.orders.count_documents({}))

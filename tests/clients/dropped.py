#!/usr/bin/env python3
"""Drops a collection again and again while others update, delete and index its documents: every command has to end.
Usage: dropped.py <port>. Uses the database drp. Prints "fine", "stuck" or "failed", and exits with 1 for the last two."""
import os, pymongo, threading, time, sys
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import threads as thread_errors
thread_errors.watch()
DROPPED={26,27,43,175,276}   # refusals that are expected while another drops
P=int(sys.argv[1]); stop=time.time()+8; stuck=[]
def w(k):
    c=pymongo.MongoClient(port=P,directConnection=True).drp; i=0
    while time.time()<stop:
        i+=1; t=time.time()
        try:
            if k==0: c.t.insert_many([{'a':j%50,'b':j} for j in range(3000)]); c.t.create_index('a')
            elif k==1: c.t.drop()
            elif k==2: c.t.delete_many({'a':i%50})
            elif k==3: c.t.update_many({'b':{'$gt':0}},{'$inc':{'b':1}})
            elif k==4: c.t.find_one_and_update({'b':{'$gt':10}},{'$inc':{'b':1}},sort=[('b',1)])
            elif k==5: c.t.drop_indexes(); c.t.distinct('a')
        except pymongo.errors.PyMongoError as e:
            err[k]=str(e)[:90]
            codes={x.get('code') for x in e.details['writeErrors']} if isinstance(e,pymongo.errors.BulkWriteError) else {getattr(e,'code',None)}
            if not codes<=DROPPED: wrong.append(f'{k}: {str(e)[:200]}')
        else: ok.add(k)
        n[k]=i
n={};err={};ok=set();wrong=[]
ts=[threading.Thread(target=w,args=(k,),daemon=True) for k in range(6)]; [t.start() for t in ts]; [t.join(16) for t in ts]
if any(t.is_alive() for t in ts): print('stuck',n,err); sys.exit(1)
try: pymongo.MongoClient(port=P,directConnection=True,serverSelectionTimeoutMS=5000).admin.command('ping')
except pymongo.errors.PyMongoError as e: print('failed: the server does not answer:',str(e)[:200]); sys.exit(1)
never=[k for k in range(6) if k not in ok]
if never: print('failed: never worked:',never,n,err); sys.exit(1)
wrong+=thread_errors.failed()
if wrong: print('failed:',len(wrong),'wrong answers, such as',wrong[:3]); sys.exit(1)
print('fine',n,err)

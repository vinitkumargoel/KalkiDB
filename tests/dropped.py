#!/usr/bin/env python3
"""Drops a collection again and again while others update, delete and index its documents: every command has to end.
Usage: dropped.py <port>. Uses the database drp. Prints "fine" or "stuck"."""
import pymongo, threading, time, sys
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
        except pymongo.errors.PyMongoError as e: err[k]=str(e)[:90]
        n[k]=i
n={};err={}
ts=[threading.Thread(target=w,args=(k,),daemon=True) for k in range(6)]; [t.start() for t in ts]; [t.join(16) for t in ts]
print('stuck' if any(t.is_alive() for t in ts) else 'fine',n,err)

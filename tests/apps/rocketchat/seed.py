# fills both servers with the same large Rocket.Chat workspace: users, rooms, subscriptions, messages with threads, reactions, files, mentions
import random,datetime,sys,time,threading
from pymongo import MongoClient
R=random.Random(7); T0=datetime.datetime(2025,6,1)
W="deploy server release budget meeting customer invoice kalki failure latency coffee lunch design review sprint planning database index query crash Straße café naïve übermäßig привет мир 数据库 テスト error fix merge branch rollback alert ticket contract vacation birthday project alpha beta gamma".split()
NU,NR,NM=3000,2000,int(sys.argv[1])
def did(p,i): return f"{p}{i:07d}xxxxxxxxx"[:17]
users=[{'_id':did('u',i),'createdAt':T0,'username':f'person{i}','name':f'Person {R.choice(W)} {i}','emails':[{'address':f'person{i}@example.com','verified':True}],'type':'user','status':R.choice(['online','offline','away','busy']),'statusConnection':'online','active':i%17!=0,'roles':['user'] if i%50 else ['user','livechat-agent'],'utcOffset':1,'__rooms':[],'_updatedAt':T0+datetime.timedelta(minutes=i),'statusText':'','lastLogin':T0+datetime.timedelta(minutes=R.randrange(500000))} for i in range(NU)]
rooms=[{'_id':did('r',i),'name':f'room-{R.choice(W)}-{i}','fname':f'Room {i}','t':R.choice('ccpd'),'msgs':0,'usersCount':0,'u':{'_id':did('u',i%NU),'username':f'person{i%NU}'},'ts':T0+datetime.timedelta(minutes=i),'ro':False,'sysMes':True,'default':False,'_updatedAt':T0,'lm':T0} for i in range(NR)]
subs=[]
for i in range(NR):
    for j in R.sample(range(NU),1500 if i<5 else R.randrange(2,40)):
        s={'_id':did('s',len(subs)),'rid':did('r',i),'u':{'_id':did('u',j),'username':f'person{j}','name':f'P {j}'},'name':rooms[i]['name'],'fname':rooms[i]['fname'],'t':rooms[i]['t'],'open':R.random()<.8,'alert':R.random()<.3,'unread':R.choice([0,0,0,1,5]),'userMentions':0,'groupMentions':0,'ts':T0,'ls':T0+datetime.timedelta(minutes=R.randrange(500000)),'_updatedAt':T0}
        if R.random()<.1: s['f']=True
        if j%7==0 and i%5==0: s['roles']=['moderator']
        if R.random()<.05: s['tunread']=[did('m',R.randrange(NM))]
        subs.append(s); rooms[i]['usersCount']+=1
def msgs():
    for i in range(NM):
        r=min(int(R.paretovariate(0.45))-1,NR-1); u=R.randrange(NU); ts=T0+datetime.timedelta(seconds=i*30)
        m={'_id':did('m',i),'rid':did('r',r),'msg':' '.join(R.choices(W,k=R.randrange(2,25))),'ts':ts,'u':{'_id':did('u',u),'username':f'person{u}','name':f'P {u}'},'mentions':[],'channels':[],'urls':[],'_updatedAt':ts}
        x=R.random()
        if x<.15 and i>1000: m['tmid']=did('m',(i//200)*200-R.randrange(1,4)*200)
        elif x<.18: m['reactions']={':+1:':{'usernames':[f'person{R.randrange(NU)}']}}
        elif x<.20: m['mentions']=[{'_id':did('u',R.randrange(NU)),'username':'p'}]
        elif x<.21: m['pinned']=True; m['pinnedAt']=ts
        elif x<.22: m['starred']=[{'_id':did('u',R.randrange(NU))}]
        elif x<.24: m['t']=R.choice(['uj','ul','au','room_changed_topic'])
        elif x<.25: m['file']={'_id':did('f',i),'name':'a.png','type':'image/png'}; m['attachments']=[{'title':'a.png','type':'file'}]
        elif x<.26: m['_hidden']=True
        elif x<.27: m['editedAt']=ts+datetime.timedelta(minutes=5)
        if i%200==0: m['tcount']=9; m['tlm']=ts; m['replies']=[did('u',u)]
        rooms[r]['msgs']+=1; rooms[r]['lm']=ts; yield m
batches=[];b=[]
for m in msgs():
    b.append(m)
    if len(b)==5000: batches.append(b);b=[]
if b: batches.append(b)
def load(port):
    d=MongoClient(f'mongodb://127.0.0.1:{port}/?directConnection=true').rocketchat; t=time.time()
    d.users.insert_many(users); d.rocketchat_room.insert_many(rooms); d.rocketchat_subscription.insert_many(subs)
    for b in batches: d.rocketchat_message.insert_many(b,ordered=False)
    print(port,'seeded',len(subs),'subs',NM,'messages in %.1fs'%(time.time()-t),flush=True)
for p in map(int,sys.argv[2:]): load(p)

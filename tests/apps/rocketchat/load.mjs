// many people chatting at once through Rocket.Chat's web API and its live connection, then a check of what is stored
import { createRequire } from 'module'; import fs from 'fs';
const { MongoClient } = createRequire('/rc/apps/meteor/package.json')('mongodb');
const U='http://127.0.0.1:3000/api/v1/', NU=+process.argv[2]||40, SEC=+process.argv[3]||30, tag='l'+Date.now().toString(36);
const lat={}, errs={}; const sleep=(n)=>new Promise(r=>setTimeout(r,n));
async function call(a,m,p,b){const t=performance.now();let r;try{const x=await fetch(U+p,{method:m,headers:{'content-type':'application/json',...(a&&{'X-Auth-Token':a.t,'X-User-Id':a.i})},body:b&&JSON.stringify(b),signal:AbortSignal.timeout(20000)});r=await x.json()}catch(e){r={success:false,error:String(e.cause?.code||e.name)}}
 const k=p.split('?')[0];(lat[k]??=[]).push(performance.now()-t);if(r.success===false||r.status==='error'){const e=k+': '+String(r.error||r.message).slice(0,150);errs[e]=(errs[e]||0)+1}return r}
const login=async(u,p)=>{const r=await call(null,'POST','login',{user:u,password:p});return {t:r.data.authToken,i:r.data.userId,u}};
const A='rocketchat.internal.admin.test'; const admin=await login(A,A);
const us=[];for(let i=0;i<NU;i+=8)us.push(...await Promise.all([...Array(Math.min(8,NU-i))].map(async(_,j)=>{const n=`${tag}u${i+j}`;await call(admin,'POST','users.create',{email:n+'@example.com',name:n,username:n,password:'Pw-123456-x',joinDefaultChannels:false});return login(n,'Pw-123456-x')})));
const rooms=[];for(let i=0;i<6;i++){const r=await call(admin,'POST',i%2?'groups.create':'channels.create',{name:`${tag}r${i}`,members:us.map(u=>u.u)});rooms.push((r.channel||r.group)._id)}
let live=0,liveIds=new Set();
const socks=await Promise.all(us.slice(0,5).map(u=>new Promise(ok=>{const w=new WebSocket('ws://127.0.0.1:3000/websocket');w.onopen=()=>w.send(JSON.stringify({msg:'connect',version:'1',support:['1']}));w.onerror=()=>{};
 w.onmessage=e=>{const d=JSON.parse(e.data);if(d.msg==='ping')w.send('{"msg":"pong"}');if(d.msg==='connected')w.send(JSON.stringify({msg:'method',method:'login',id:'1',params:[{resume:u.t}]}));if(d.msg==='result'&&d.id==='1'){rooms.forEach((r,i)=>w.send(JSON.stringify({msg:'sub',id:'s'+i,name:'stream-room-messages',params:[r,false]})));setTimeout(()=>ok(w),800)}if(d.msg==='changed'&&d.collection==='stream-room-messages'){live++;liveIds.add(d.fields.args[0]._id)}}})));
const sent=new Map(),deleted=new Set(),edited=new Map(),reacted=new Map(),end=Date.now()+SEC*1000,pick=a=>a[Math.random()*a.length|0];const roots=[];
await Promise.all(us.map(async(u,n)=>{const mine=[];let k=0;while(Date.now()<end){const x=Math.random(),rid=pick(rooms);
 if(x<.45||!mine.length){const id=`${tag}-${n}-${k++}`;const tm=x<.1&&roots.length?pick(roots):null;const r=await call(u,'POST','chat.sendMessage',{message:{_id:id,rid:tm?tm.rid:rid,msg:`hello ${id} ${pick(['deploy','Straße','café','привет'])} @${pick(us).u}`,...(tm&&{tmid:tm.id})}});if(r.success){sent.set(id,{rid:tm?tm.rid:rid,tmid:tm?.id});mine.push(id);if(roots.length<20&&!tm){roots.push({id,rid})}}}
 else if(x<.55){const id=pick([...sent.keys()]);const r=await call(u,'POST','chat.react',{messageId:id,emoji:':+1:',shouldReact:true});if(r.success)(reacted.has(id)?reacted.get(id):reacted.set(id,new Set()).get(id)).add(u.u)}
 else if(x<.62){const id=pick(mine),t='edited '+Math.random();if(roots.some(z=>z.id===id))continue;const r=await call(u,'POST','chat.update',{roomId:sent.get(id).rid,msgId:id,text:t});if(r.success)edited.set(id,t)}
 else if(x<.66&&mine.length>3){const id=mine.at(-1);if(!roots.some(z=>z.id===id)){mine.pop();const r=await call(u,'POST','chat.delete',{roomId:sent.get(id).rid,msgId:id});if(r.success)deleted.add(id)}}
 else if(x<.8)await call(u,'POST','subscriptions.read',{rid});
 else if(x<.9)await call(u,'GET',`chat.search?roomId=${rid}&searchText=deploy&count=20`);
 else await call(u,'GET',`${rooms.indexOf(rid)%2?'groups':'channels'}.history?roomId=${rid}&count=50`)}}));
await sleep(3000);
const c=await MongoClient.connect('mongodb://127.0.0.1:27017/?directConnection=true'),d=c.db('rocketchat');
const docs=new Map((await d.collection('rocketchat_message').find({rid:{$in:rooms}}).toArray()).map(m=>[m._id,m]));
const bad={lostMessage:0,notDeleted:0,lostEdit:0,lostReaction:0,roomCount:[],threadCount:[],notLive:0};
for(const [id] of sent){const m=docs.get(id);if(!liveIds.has(id))bad.notLive++;if(deleted.has(id)){if(m&&!m.t)bad.notDeleted++;continue}if(!m){bad.lostMessage++;continue}if(edited.has(id)&&m.msg!==edited.get(id))bad.lostEdit++;for(const x of reacted.get(id)||[])if(!m.reactions?.[':+1:']?.usernames.includes(x))bad.lostReaction++}
for(const r of await d.collection('rocketchat_room').find({_id:{$in:rooms}}).toArray()){const n=[...docs.values()].filter(m=>m.rid===r._id).length;bad.roomCount.push([r.msgs,n].join('/'))}
for(const r of roots){const m=docs.get(r.id);const n=[...docs.values()].filter(x=>x.tmid===r.id).length;if((m?.tcount||0)!==n)bad.threadCount.push(`${m?.tcount}/${n}`)}
const q=(a,p)=>{a.sort((x,y)=>x-y);return +a[Math.min(a.length-1,a.length*p|0)].toFixed(1)};
console.log(JSON.stringify({requests:Object.values(lat).reduce((a,b)=>a+b.length,0),sent:sent.size,live,bad,errs,ms:Object.fromEntries(Object.entries(lat).map(([k,v])=>[k,[v.length,q(v,.5),q(v,.95),q(v,1)]]))},null,1));process.exit(0);

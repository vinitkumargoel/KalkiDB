// Many people at once on one server, with live streams, and the server's own promises checked at the end:
// no gap or repeat in a channel's numbers, right unread counts, reaction counts that fit, streams that miss and repeat nothing, expired presence gone.
// node crowd.js <port> [seconds] [clients] [kill command]    The command, if given, is run now and then to kill the server and start it again.
import { exec } from "node:child_process";
import { Chat } from "./chat.js";
import { connect, random, who } from "./lib.js";
const port = +process.argv[2], secs = +(process.argv[3] ?? 15), N = +(process.argv[4] ?? 24), kill = process.argv[5];
const sleep = (ms) => new Promise((f) => setTimeout(f, ms)), dbn = "crowd", problems = [], errors = {}, lat = {}, said = [];
const client = await connect(port, { maxPoolSize: N * 2 + 20 }), chat = new Chat(client, dbn); await client.db(dbn).dropDatabase();
const { ObjectId } = await import("mongodb"); chat.id = () => new ObjectId(); await chat.setup();
const users = []; for (let i = 0; i < N; i++) users.push((await chat.addUser({ handle: "u" + i, teams: [] })).insertedId);
const rooms = []; for (let i = 0; i < 4; i++) { rooms.push(await chat.createChannel("w", "r" + i, users[0])); await chat.join(rooms[i], users); }
const stop = { at: performance.now() + secs * 1000, done: false }, r0 = random(7);
const seen = rooms.map(() => []); const all = [];
async function listen(open, onto, last) { // goes on from the last token by itself after each break, as a client of a chat does
  let token; while (!stop.done) { const s = open(token ? { resumeAfter: token } : { startAtOperationTime: since }); try { for (;;) { const e = await s.next(); token = e._id; onto.push(e); if (e.fullDocument?.text === "END") return; } } catch (e) { errors["stream " + (e.code ?? e.name)] = (errors["stream " + (e.code ?? e.name)] ?? 0) + 1; await sleep(100); } finally { await s.close().catch(() => {}); } } }
const since = (await client.db("admin").command({ ping: 1 })).operationTime;
const listeners = [...rooms.map((c, i) => listen((o) => chat.watchChannel(c, o), seen[i])), listen((o) => chat.db.watch([], { fullDocument: "updateLookup", ...o }), all)];
const timed = async (k, f) => { const t = performance.now(); try { const x = await f(); (lat[k] ??= []).push(performance.now() - t); return x; } catch (e) { const n = `${k} ${e.code ?? e.name}: ${e.message.slice(0, 80)}`; errors[n] = (errors[n] ?? 0) + 1; if (kill) await sleep(50); } };
const known = [];
await Promise.all([...users.map(async (u, i) => { const r = random(100 + i); while (performance.now() < stop.at) { const c = r.pick(rooms), k = r(), m = known.length ? known[known.length - 1 - r.int(Math.min(40, known.length))] : null;
  if (!m || k < 0.35) { const x = await timed("post", () => chat.post(c, u, `hello ${r.int(1000)} deploy`, { mentions: r.chance(0.2) ? r.some(users.filter((v) => v !== u), 2) : [], ...(m?.c === c && r.chance(0.3) ? { parentId: m._id } : {}) })); if (x) { known.push({ ...x, c }); said.push(x._id); } }
  else if (k < 0.6) await timed("react", () => chat.reactAtOnce(m._id, u, r.pick([":a:", ":b:"])));
  else if (k < 0.7) await timed("markRead", () => chat.markRead(m.c, u, m.seq)); else if (k < 0.8) await timed("history", () => chat.history(c)); else if (k < 0.87) await timed("sidebar", () => chat.sidebar(u));
  else if (k < 0.92) await timed("search", () => chat.search(c, "deploy " + r.int(1000))); else if (k < 0.96) await timed("thread", () => chat.thread(m._id)); else await timed("remove", () => chat.remove(m._id, u)); } }),
  (async () => { while (kill && performance.now() < stop.at - 4000) { await sleep(2000 + r0.int(2000)); await new Promise((f) => exec(kill, f)); } })()]);
await chat.heartbeat(users[0], "gone", 0); await chat.heartbeat(users[1], "here");
const t = performance.now(); while (await chat.presence.findOne({ _id: users[0] })) { if (performance.now() - t > 70000) { problems.push("expired presence is still there"); break; } await sleep(200); }
if (!(await chat.presence.findOne({ _id: users[1] })) && performance.now() - t < 25000) problems.push("presence expired too soon");
// what must hold
for (const [i, c] of rooms.entries()) {
  const ch = await chat.channels.findOne({ _id: c }), ms = await chat.messages.find({ channelId: c }).sort({ seq: 1 }).toArray();
  if (ms.some((m, j) => m.seq !== j + 1) || ch.seq !== ms.length) problems.push(`room ${i}: numbers have a gap: ${ch.seq} and ${ms.length}`);
  for (const m of ms) { for (const x of m.reactions) if (x.count !== x.users.length || new Set(x.users.map(String)).size !== x.users.length || !x.count) problems.push("reaction count wrong " + JSON.stringify(x));
    if (m.thread) { const n = ms.filter((y) => y.parentId?.equals(m._id) && !y.deletedAt).length; if (n !== m.thread.count) problems.push(`thread ${m._id} says ${m.thread.count}, has ${n}`); } }
  for (const w of await chat.members.find({ channelId: c }).hint({ $natural: 1 }).toArray()) { const y = await chat.members.findOne({ userId: w.userId, channelId: c }); if (y?.unread !== w.unread) problems.push("index and scan differ on unread"); if (w.unread < 0) problems.push("unread below zero"); }
}
const have = new Set((await chat.messages.find({}, { projection: { _id: 1 } }).toArray()).map((m) => String(m._id))); const lost = said.filter((x) => !have.has(String(x))); if (lost.length) problems.push(`${lost.length} confirmed messages lost`);
for (const c of rooms) { const n = (await chat.channels.findOneAndUpdate({ _id: c }, { $inc: { seq: 1 } }, { returnDocument: "after" })).seq; await chat.messages.insertOne({ _id: chat.id(), channelId: c, authorId: users[0], seq: n, text: "END", createdAt: new Date() }); await sleep(20); }
const late = sleep(20000).then(() => "late"); if ((await Promise.race([Promise.all(listeners), late])) === "late") problems.push("a stream did not come to its end in 20 s"); stop.done = true;
for (const [i, c] of rooms.entries()) {
  const ins = seen[i].filter((e) => e.operationType === "insert").map((e) => e.fullDocument.seq), n = (await chat.channels.findOne({ _id: c })).seq;
  if (ins.length !== n || ins.some((s, j) => s !== j + 1)) problems.push(`room ${i}: its stream shows ${ins.length} new messages of ${n}, in order: ${ins.every((s, j) => !j || s > ins[j - 1])}`);
  const state = new Map(); for (const e of seen[i]) { const k = String(e.documentKey._id), was = state.get(k); if (e.operationType === "update" && was && JSON.stringify(was) !== JSON.stringify(e.fullDocumentBeforeChange)) { problems.push(`room ${i}: a pre-image is not the post-image before it`); break; } state.set(k, e.fullDocument); }
  for (const m of await chat.messages.find({ channelId: c }).toArray()) if (JSON.stringify(state.get(String(m._id))) !== JSON.stringify(m)) { problems.push(`room ${i}: the last event of a message is not what is stored`); break; }
}
const q = (l, p) => l.sort((a, b) => a - b)[Math.floor(l.length * p)].toFixed(1);
console.log(`${await who(client)}: ${Object.values(lat).reduce((s, l) => s + l.length, 0)} operations, ${all.length} events; ms p50/p99/max: ` + Object.entries(lat).map(([k, l]) => `${k} ${q(l, 0.5)}/${q(l, 0.99)}/${q(l, 0.9999)} (${l.length})`).join(", "));
console.log("errors", errors); console.log(problems.length ? "PROBLEMS\n" + [...new Set(problems)].slice(0, 20).join("\n") : "all promises kept"); process.exit(problems.length ? 1 : 0);

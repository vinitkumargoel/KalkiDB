// The same day in the life of a team chat on both servers, step by step, comparing each answer, then everything stored and every change event.
// node workload.js [seed] [steps]
import { Chat } from "./chat.js";
import { PORTS, connect, random, ids, outcome, event, tidy, who, Report } from "./lib.js";
const seed = +(process.argv[2] ?? 1), steps = +(process.argv[3] ?? 3000), r = random(seed), report = new Report();
let clock = Date.UTC(2026, 10, 2, 8);
const dbn = `chat${seed}`, names = Object.keys(PORTS), clients = {}, chats = {}, events = {}, streams = {};
for (const n of names) {
  clients[n] = await connect(PORTS[n]); await clients[n].db(dbn).dropDatabase();
  chats[n] = new Chat(clients[n], dbn, { now: () => new Date(clock), id: ids() }); await chats[n].setup();
  events[n] = [];
}
const time = Object.fromEntries(names.map((n) => [n, {}]));
async function both(kind, input, f) {
  const out = [];
  for (const n of names) { const t = performance.now(); out.push(await outcome(() => f(chats[n]))); const s = (time[n][kind] ??= [0, 0]); s[0]++; s[1] += performance.now() - t; }
  report.check(kind, input, ...out.map(tidy)); return out[0].ok;
}
const words = "deploy server release bug fixing fixed fixes running runs run meeting lunch review the and is café naïve résumé Straße 东京 🚀 :tada: http://x.io/a?b=c don't it's over-the-top v2.1 ERROR error_code 42 customer customers".split(" ");
const phrase = (n = 1 + r.int(12)) => Array.from({ length: n }, () => r.pick(words)).join(" ");
const emoji = [":+1:", ":tada:", ":eyes:", ":heart:", ":fire:", ":ok_hand:", ":rocket:", "bad emoji"];
const users = [], channels = [], messages = [];
for (let i = 0; i < 25; i++) { const name = r.pick(["Zoë", "adam", "Émile", "Bob"]) + i; users.push((await both("addUser", { i }, (c) => c.addUser({ handle: `User${i}`, name, teams: [{ id: i % 3, role: "dev" }] }))).insertedId); }
await both("duplicate user", {}, (c) => c.addUser({ handle: "uSER3" })); await both("findUser", {}, (c) => c.findUser("USER7"));
for (let i = 0; i < 5; i++) { channels.push(await both("createChannel", { i }, (c) => c.createChannel("w1", `room-${i}`, users[i]))); const who = r.some(users, 12); await both("join", {}, (c) => c.join(channels[i], who)); }
await both("duplicate channel", {}, (c) => c.createChannel("w1", "room-1", users[0]));
const every = [{ $match: { "ns.coll": { $in: ["messages", "members", "channels", "notifications"] } } }];
for (const n of names) {
  const s = (streams[n] = chats[n].db.watch(every, { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable", showExpandedEvents: true })); await s.tryNext();
  s.room = []; const w = chats[n].watchChannel(channels[0]); await w.tryNext(); streams[n].w = w;
}
for (let i = 0; i < steps; i++) {
  clock += r.chance(0.05) ? r.int(4e6) : r.int(60) * 1000 * r.int(2);
  const u = r.pick(users), ch = r.pick(channels), m = messages.length ? r.pick(messages) : null, k = r(), t = phrase(), e = r.pick(emoji);
  if (k < 0.25 || !m) {
    const o = { mentions: r.chance(0.3) ? r.some(users, 1 + r.int(3)) : [] };
    if (m && r.chance(0.3)) { const p = messages.filter((x) => x.ch === ch); if (p.length) o.parentId = r.pick(p)._id; }
    if (m && r.chance(0.2)) o.quoteId = m._id;
    if (r.chance(0.2)) o.attachments = Array.from({ length: 1 + r.int(3) }, () => ({ name: r.pick(["plan.pdf", "deploy notes.txt", "photo.png"]), size: r.pick([10, 2.5e6, 6e7]) }));
    if (r.chance(0.3)) o.meta = { client: r.pick(["web", "ios"]), tags: r.some(["a", "b", "c"], r.int(4)), v: { n: r.int(5) } };
    const got = await both("post", { ch, u, t, o }, (c) => c.post(ch, u, t, o)); if (got) messages.push({ ...got, ch });
  } else if (k < 0.45) await both("react", { m, u, e }, (c) => c.react(m._id, u, e));
  else if (k < 0.55) await both("reactAtOnce", { m, u, e }, (c) => c.reactAtOnce(m._id, u, e));
  else if (k < 0.62) await both("edit", { m, t }, async (c) => c.edit(m._id, (await c.messages.findOne({ _id: m._id }))?.authorId, t));
  else if (k < 0.65) await both("remove", { m }, (c) => c.remove(m._id, u));
  else if (k < 0.68) await both("pin", { m }, (c) => c.pin(m.ch, m._id, u));
  else if (k < 0.75) await both("markRead", { m, u }, (c) => c.markRead(m.ch, u, m.seq));
  else if (k < 0.76) { const v = r.pick(users); await both("join", { ch, u, v }, (c) => c.join(ch, [u, v])); }
  else if (k < 0.77) { const v = r.pick(users); await both("openDm", { u, v }, (c) => c.openDm("w1", u, v)); }
  else if (k < 0.78) await both("mute", { ch, u }, (c) => c.members.updateOne({ channelId: ch, userId: u }, [{ $set: { muted: { $not: "$muted" } } }]));
  else if (k < 0.82) { const p = await both("byAuthor", { u }, (c) => c.byAuthor(u, null, 7)); if (p?.length === 7) await both("byAuthor next", { u, p: p[6] }, (c) => c.byAuthor(u, p[6], 7)); }
  else if (k < 0.85) await both("history", { m }, (c) => c.history(m.ch, m.seq));
  else if (k < 0.87) await both("around", { m }, (c) => c.around(m.ch, m.seq));
  else if (k < 0.89) await both("thread", { m }, (c) => c.thread(m._id));
  else if (k < 0.90) await both("quoteChain", { m }, (c) => c.quoteChain(m._id));
  else if (k < 0.92) await both("sidebar", { u }, (c) => c.sidebar(u));
  else if (k < 0.96) { const q = r.pick([phrase(1), phrase(2), `"${phrase(2)}"`, `${phrase(1)} -${phrase(1)}`, `"${r.pick(words)}" ${phrase(2)} -"${phrase(2)}"`]), recent = r.chance(0.4);
    await both("search", { ch, q }, (c) => c.search(ch, q, recent ? { from: new Date(clock - 5e7), to: new Date(clock) } : {})); await both("searchFacets", { ch, q }, (c) => c.searchFacets(ch, q)); }
  else if (k < 0.97) { const q = r.pick(["CAFÉ", "strasse", "RUN", "err", "🚀"]); await both("searchPlain", { q }, (c) => c.searchPlain(ch, q)); }
  else if (k < 0.98) await both("popular", { ch }, (c) => c.popular(ch));
  else if (k < 0.985) await both("bursts", { ch }, (c) => c.bursts(ch));
  else if (k < 0.99) await both("hours", { ch }, (c) => c.hours(ch));
  else if (k < 0.993) await both("rollup", {}, (c) => c.rollup());
  else if (k < 0.996) await both("overview", {}, (c) => c.db.collection("channelOverview").find({}).sort({ _id: 1 }).toArray());
  else await both("distinct", {}, async (c) => [await c.messages.distinct("reactions.emoji", { channelId: ch }), await c.messages.distinct("reactions.users", { channelId: ch, "reactions.count": { $gt: 1 } })]);
}
for (const n of ["users", "channels", "members", "messages", "notifications", "dailyStats", "leaderboard"]) await both(`stored ${n}`, {}, (c) => c.db.collection(n).find().sort({ _id: 1 }).toArray());
for (const n of names) { // to the end of both streams
  const end = ids("eeee")(); await chats[n].messages.insertOne({ _id: end, channelId: channels[0], authorId: users[0], seq: 1e6, text: "end", createdAt: new Date(0) });
  for (const [k, s] of [["all", streams[n]], ["room", streams[n].w]]) { const l = (events[n][k] = []); for (;;) { const e = await s.next(); l.push(tidy(event(e))); if (e.documentKey?._id?.equals?.(end)) break; } await s.close(); }
}
for (const k of ["all", "room"]) { const [a, b] = names.map((n) => events[n][k]); report.check(`number of events ${k}`, {}, a.length, b.length); a.forEach((e, i) => report.check(`event ${k} ${e.operationType} ${e.ns?.coll}`, { i }, e, b[i])); }
for (const n of names) console.log(`${n}: ${await who(clients[n])}`); report.print();
console.log("\nmean milliseconds: " + Object.keys(time.mongodb).map((k) => `${k} ${names.map((n) => (time[n][k][1] / time[n][k][0]).toFixed(2)).join("/")}`).join(", "));
for (const n of names) { await clients[n].db(dbn).dropDatabase(); await clients[n].close(); }
process.exit(report.kinds.size ? 1 : 0);

// Some weeks of the email service, the same steps on both servers: every answer, then all that is stored, is compared.  node run.mjs [seed] [steps]
import { writeFileSync } from "node:fs";
import { connect, rng, oid, attempt, differ, canon } from "./lib.mjs";
import { Mail, REPORTS, DAY } from "./app.mjs";
import { T0, mail, query, LABELS, PEOPLE } from "./world.mjs";
const S = +(process.argv[2] || 1), N = +(process.argv[3] || 600), r = rng(S), s = await connect(`mail_run_${S}`), apps = ["mongodb", "kalkidb"].map((k) => new Mail(s[k].client, s[k].db, { keepTombstones: 2e9 })), BOXES = ["u1", "u2", "u3"];
await Promise.all(apps.map((a) => a.setup()));
let now = T0, n = 0, next = 1; const out = [], times = {}, sent = Object.fromEntries(BOXES.map((b) => [b, []])), tokens = {}, holds = []; const kinds = {};
async function step(name, run, op = {}) {
  const [a, b] = await Promise.all(apps.map((x) => attempt(() => run(x)))); n++; const t = (times[name] ??= [0, 0, 0, 0]); t[0]++; t[1] += a.ms; t[2] += b.ms; if (a.failed) t[3]++;
  const k = differ(a, b); if (k !== "same") { (kinds[k] ??= {})[name] = ((kinds[k] ??= {})[name] ?? 0) + 1; out.push({ kind: k, name, op, n, mongodb: a.v, kalkidb: b.v }); } return a.v;
}
for (const [i, b] of BOXES.entries()) await step("open", (a) => a.openMailbox(b, `${b}@mail.test`, new Date(now)), i);
for (let i = 0; i < 12; i++) { const b = r.pick(BOXES), q = query(r), act = r.pick([{ add: [r.pick(LABELS)] }, { add: ["archive"], remove: ["inbox"] }, { add: ["spam"], remove: ["inbox"], read: true }, { star: true }, { add: [r.pick(LABELS)], keepDays: 20000 }]); await step("filter", (a) => a.addFilter(b, `f${i}`, i, q, act, i % 5 === 0), q); }
const filter = (b) => r.pick([() => ({ labels: r.pick(LABELS) }), () => ({ "from.addr": r.pick(PEOPLE).addr }), () => ({ at: { $lt: new Date(now - r.int(30) * DAY) }, "flags.read": true }), () => ({ size: { $gte: 100000 } }), () => ({ thread: sent[b].length ? r.pick(sent[b])._id : null }), () => ({ $or: [{ labels: { $all: ["archive", r.pick(LABELS)] } }, { "attachments.name": /pdf$/i }] })])();
for (let i = 0; i < N; i++) {
  now += r.int(6 * 3600e3); const b = r.pick(BOXES), at = new Date(now), x = r();
  if (x < 0.42) { const list = sent[b], reply = list.length && r.maybe(0.5) ? list[Math.max(0, list.length - 1 - r.zipf(60))] : null, m = r.maybe(0.03) && list.length ? r.pick(list) : mail(r, next++, { reply, box: b }); if (r.maybe(0.1)) m.sent = true; list.push(m); await step("deliver", (a) => a.deliver(b, { ...m }, at), m); }
  else if (x < 0.5) { const f = filter(b), act = r.pick([{ add: [r.pick(LABELS)] }, { add: ["trash"], remove: ["inbox", "archive"] }, { read: true }, { read: false, star: true }, { remove: [r.pick(LABELS)] }]); await step("change", (a) => a.change(b, f, act, at), [f, act]); }
  else if (x < 0.53) { const f = r.maybe(0.5) ? { labels: "trash" } : filter(b); await step("purge", (a) => a.purge(b, f, at, { chunk: 7 }), f); }
  else if (x < 0.56) { const ids = r.some(sent[b], 3).map((m) => m._id), u = new Date(now + r.int(5) * DAY); await step("snooze", (a) => a.snooze(b, ids, u)); }
  else if (x < 0.59) await step("wake", (a) => a.wake(at));
  else if (x < 0.66) { const d = `${b}/${r.int(4)}`, t = tokens[d] ?? 0, v = await step("sync", (a) => a.sync(b, t, 20), [b, t]); tokens[d] = v.token ?? t; }
  else if (x < 0.82) { const q = query(r), o = { limit: 1 + r.int(40), skip: r.pick([0, 0, r.int(9)]), ...(r.maybe(0.6) ? { sort: r.pick(["newest", "largest"]) } : {}) }; await step("search", (a) => a.search(b, q, o), [q, o]); await step("count", (a) => a.count(b, q), q); }
  else if (x < 0.85) { const q = query(r); await step("facets", (a) => a.facets(b, q), q); }
  else if (x < 0.93) { const k = r.pick(Object.keys(REPORTS)); await step("report " + k, (a) => a.report(k, b)); }
  else if (x < 0.96) { const l = r.pick(["inbox", "archive", ...LABELS]), p = await step("page", (a) => a.page(b, l, { limit: 5 })); if (Array.isArray(p) && p.length === 5) { await step("page", (a) => a.page(b, l, { before: p[4], limit: 5 })); await step("thread", (a) => a.thread(b, p[2]._id)); } }
  else if (x < 0.975) { if (holds.length && r.maybe(0.5)) { const h = holds.pop(); await step("release", (a) => a.release(h)); } else { const h = `h${i}`, q = query(r), bs = r.some(BOXES, 2); holds.push(h); await step("hold", (a) => a.hold(h, bs, q, at), q); } }
  else { const rules = [{ label: "spam", days: 5 }, { label: r.pick(LABELS), days: 20 }]; await step("retention", (a) => a.setRetention(b, rules)); await step("retain", (a) => a.retain(at)); }
}
for (const c of ["mailboxes", "messages", "threads", "labels", "filters", "blobs", "tombstones", "holds"]) { await step("stored " + c, (a) => a[c].aggregate([{ $sort: { _id: 1 } }, ...(c === "labels" ? [{ $replaceWith: { _id: "$_id", system: "$system", total: "$total", unread: "$unread" } }] : [])]).toArray()); await step("indexes " + c, async (a) => (await a[c].indexes()).sort((x, y) => (x.name < y.name ? -1 : 1))); }
await step("options", async (a) => (await a.db.listCollections().toArray()).map(({ info, ...x }) => x).sort((x, y) => (x.name < y.name ? -1 : 1)));
// the rules of the service, which must hold on both
for (const a of apps) {
  const broken = []; for (const b of BOXES) { const [m, box] = [await a.messages.find({ box: b }).toArray(), await a.mailboxes.findOne({ _id: b })]; if (box.count !== m.length) broken.push([b, "count", box.count, m.length]); if (box.used !== m.reduce((x, y) => x + y.size, 0)) broken.push([b, "size"]);
    for (const l of await a.labels.find({ box: b }).toArray()) { const w = m.filter((x) => x.labels.some((y) => y.localeCompare(l.name, "en", { sensitivity: "accent" }) === 0)); if (w.length !== l.total || w.filter((x) => !x.flags.read).length !== l.unread) broken.push([b, l.name, l.total, w.length]); } } if (broken.length) console.log(a === apps[0] ? "mongodb" : "kalkidb", "rules broken", broken);
}
console.log(`seed ${S}: ${n} steps, ${out.length} differences`, JSON.stringify(kinds)); if (process.argv.includes("--times")) console.table(Object.fromEntries(Object.entries(times).map(([k, t]) => [k, { times: t[0], mongodb: +(t[1] / t[0]).toFixed(2), kalkidb: +(t[2] / t[0]).toFixed(2), failed: t[3] }])));
writeFileSync(`/tmp/mail-run-${S}.json`, out.map((x) => canon(x)).join("\n")); for (const x of Object.values(s)) await x.client.close();

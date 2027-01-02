"use strict";
// What all pages work with: the server, what came from it, and what clicks and keys do. Loaded last. Everything the pages show comes from the server's commands, see api() and cmd(); src/doors/dashboard answers them.

// ---- the server ----
/** Who signs in or out does so in all tabs of this browser. The others begin anew then, so that none shows what another user may not see. */
const signedIn = new BroadcastChannel("signed-in");
signedIn.onmessage = () => location.reload();
/** For whom the page asks. The server refuses it if someone else has signed in meanwhile. */
const asMe = (me = ME.user && `${ME.db}.${ME.user}`) => me ? `as=${encodeURIComponent(me)}` : "";
/** What an answer says of who is signed in, if that is not the one whom this page shows. */
async function notMe(status) {
  if (status === 409) location.reload();
  if (status === 401 && ME.user) { ME = await api("state"); draw() }
}
class Refused extends Error { constructor(text, code) { super(text); this.code = code } }
/** What the address says for once when the browser comes back from single sign-on: by that the server knows who that was. */
let came = new URLSearchParams(location.search).get("came");
if (came) history.replaceState(null, "", location.pathname + location.hash);
async function api(path, doc = {}, asMaps) {
  let r, body;
  try {
    r = await fetch(`/api/${path}?${path !== "state" ? asMe() : came ? `came=${encodeURIComponent(came)}` : asMe(kept("me"))}`, { method: "POST", headers: { "Content-Type": "application/bson" }, body: encode(doc) });
    body = new Uint8Array(await r.arrayBuffer());
  } catch { throw new Refused("Can't reach the server. Check that it is running.", "gone") }
  if (r.ok) {
    const d = decode(body, asMaps);
    // (a page that begins anew has only the cookies, and another server on this machine may have put some of its own beside them)
    if (path === "state" && d.user) kept("me", `${d.db}.${d.user}`);
    if (path === "state" && came) { came = null; signedIn.postMessage("in") }
    return d;
  }
  await notMe(r.status);
  throw new Refused(new TextDecoder().decode(body), r.status);
}
const answered = r => { if (r.ok) return r; throw new Refused(r.errmsg, r.code) };
/** A member of a replica set answers what only reads also while it is a secondary: one looks at this server, not at its primary. */
const READS = new Set(["find", "aggregate", "count", "distinct", "explain"]), fromHere = () => ME.set ? { $readPreference: { mode: "secondaryPreferred" } } : {};
/** Runs a command that a person asked for. Documents in a cursor's batch come back as Maps. */
const cmd = async (db, command) => {
  const r = answered(await api("command", { ...command, $db: db, ...READS.has(Object.keys(command)[0]) && fromHere() }, ["firstBatch"]));
  if (r.writeErrors?.length) throw new Refused(r.writeErrors[0].errmsg, r.writeErrors[0].code);
  if (r.writeConcernError) throw new Refused(r.writeConcernError.errmsg, r.writeConcernError.code);
  return r;
};
/** The same for what the page itself wants to know. The server doesn't count these, so that watching it leaves no trace in the numbers. */
const look = async (db, command) => answered(await api("look", { ...command, $db: db, ...fromHere() }));
const list = async (db, command) => (await look(db, command)).cursor.firstBatch;
const own = async (path, doc) => answered(await api(path, doc));
const may = p => p.catch(e => { if (e.code === "gone" || e.code === 401) throw e; return null });
const READ_TIME = 10000;
const explained = e => e.code === 13 ? "Your user may not see this. A user with the role root, or clusterMonitor for what the server does, can." : e.code === 13436 ? "This server belongs to a replica set that has not been started, or it is still copying the data of the others. The page Replication says more." : esc(e.message);

// ---- what the page remembers ----
/** Who is signed in, and what the server says of itself. */
let ME = {};
/** What the screens show. `from` holds how many documents to skip for each page after the first, up to the one shown. */
const S = { db: "", coll: "", tab: "documents", filter: "", sort: "", from: [], range: "live", paused: false, shape: "table", trail: 100, pipe: '[\n  { $match: {  } },\n  { $limit: 20 }\n]' };
/** What came from the server. */
const D = { dbs: [], colls: {}, open: new Set(), live: [], past: {}, ops: [], conns: [], hot: null, slow: [], building: new Set() };
const ns = () => `${S.db}.${S.coll}`;
const refs = a => { const i = a.indexOf("."); return [a.slice(0, i), a.slice(i + 1)] };

// ---- what changes while one looks ----
/** `first` is what has to be applied before this: pollPast fills D.live when it is empty or old. */
async function pollNow(first) {
  const r = await own("now"); await first;
  const v = new DataView(r.v.bytes.buffer, 5), all = Array.from({ length: POINT }, (_, i) => v.getFloat64(8 * i, true)), before = D.now, now = { up: Number(r.up), all }, gap = before ? now.up - Number(before.up) : 0;
  D.now = { ...r, all, at: performance.now() };
  // each point is the mean of the 5 seconds before it, as those of the past are: until there are so many, the last one of the past helps out
  if (!(gap > 0 && gap < 15000)) { D.counts = [now]; D.last = D.live.at(-1); return }
  D.counts.push(now);
  while (D.counts.length > 2 && now.up - D.counts[1].up >= 4900) D.counts.shift();
  const from = D.counts[0], secs = (now.up - from.up) / 1000, share = D.last && Date.now() - D.last.t < 15000 ? Math.min(1, secs / 5) : 1;
  D.live.push({ t: Date.now(), v: all.map((x, i) => i < SUMS ? (x - from.all[i]) / secs * share + (share < 1 ? D.last.v[i] * (1 - share) : 0) : x) });
  while (D.live.length > 150) D.live.shift();
}
async function pollPast() {
  const range = S.range; // the one asked for: another may be chosen while the answer is on its way
  const r = await own("past", tierOf(range)), of = pastOf(r), now = Date.now();
  if (range !== "live") D.past[range] = of;
  else if (!(now - D.live.at(-1)?.t < 4000)) D.live = of.slice(-24); // empty, or left alone while another page was open
}
const RUNNING = { aggregate: 1, pipeline: [{ $currentOp: { allUsers: true } }, { $match: { active: true, microsecs_running: { $gte: 1000000 } } }, { $sort: { microsecs_running: -1 } }, { $limit: 50 }], cursor: {} };
const pollOps = async () => D.ops = await list("admin", RUNNING);
async function pollConns() {
  D.conns = await list("admin", { aggregate: 1, pipeline: [{ $currentOp: { allUsers: true, idleConnections: true } }, { $match: { client: { $exists: true }, appName: { $ne: "KalkiDB dashboard" } } },
    { $group: { _id: { app: "$appName", driver: "$clientMetadata.driver.name", version: "$clientMetadata.driver.version", from: { $first: { $getField: { field: "captures", input: { $regexFind: { input: "$client", regex: "^(.*):[0-9]+$" } } } } } }, n: { $sum: 1 } } },
    { $sort: { n: -1 } }, { $limit: 100 }], cursor: { batchSize: 100 } });
}

// ---- collections ----
const HIDDEN = new Set(["admin", "config", "local", "kalkidb_files"]);
/** The databases' names, the server's own last. D.stale: a pipeline may have made a database since these were read. */
async function loadNames() {
  D.dbs = (await look("admin", { listDatabases: 1, nameOnly: true, authorizedDatabases: true })).databases.map(d => d.name).sort((a, b) => HIDDEN.has(a) - HIDDEN.has(b) || (a < b ? -1 : 1));
  D.stale = false;
}
async function loadDbs() {
  await loadNames();
  if (!D.dbs.includes(S.db)) [S.db, S.coll] = [D.dbs.find(d => !HIDDEN.has(d)) || "", ""];
  if (S.db) D.open.add(S.db);
  if (D.dbs.length <= 8) D.dbs.filter(d => !HIDDEN.has(d)).forEach(d => D.open.add(d));
  await Promise.all([...D.open].filter(d => D.dbs.includes(d)).map(loadColls));
  if (S.db && !D.colls[S.db]?.some(c => c.name === S.coll)) S.coll = D.colls[S.db]?.[0]?.name || "";
}
async function loadColls(db) {
  const all = (await list(db, { listCollections: 1, nameOnly: true, authorizedCollections: true, cursor: { batchSize: 10000 } })).filter(c => !c.name.startsWith("system.") || c.name === "system.profile").sort((a, b) => a.name < b.name ? -1 : 1);
  D.colls[db] = all;
  // one question for the sizes of all of them; views have none
  const plain = all.filter(c => c.type === "collection").slice(0, 100), count = [{ $collStats: { count: {} } }, { $project: { ns: 1, count: 1 } }];
  if (!plain.length) return;
  const counts = await may(list(db, { aggregate: plain[0].name, pipeline: [...count, ...plain.slice(1).map(c => ({ $unionWith: { coll: c.name, pipeline: count } }))], cursor: { batchSize: 100 } }));
  for (const n of counts || []) { const c = all.find(c => c.name === refs(n.ns)[1]); if (c) c.count = n.count }
}
const address = () => D.hello?.me || `${location.hostname}:${ME.port}`;
const uri = password => { const more = [ME.auth && ME.db && `authSource=${encodeURIComponent(ME.db)}`, ME.set && `replicaSet=${encodeURIComponent(ME.set)}`, ME.tls && "tls=true"].filter(Boolean).join("&"); return `mongodb://${ME.auth ? encodeURIComponent(ME.user) + (password ? ":" + password : "") + "@" : ""}${location.hostname}:${ME.port}/${more ? "?" + more : ""}` };
const day = d => d.toLocaleDateString("en-GB", { day: "numeric", month: "short", year: "numeric" });
async function formNames() { await loadNames(); await Promise.all(D.dbs.filter(d => !HIDDEN.has(d)).slice(0, 50).map(d => may(loadColls(d)))) }
const nameOf = k => (k instanceof Map ? [...k] : Object.entries(k)).map(([f, v]) => `${f}_${v?.valueOf()}`).join("_");
/** Starts building an index. That can take minutes, so nobody waits for it. */
function addIndex(place, key, more = {}) {
  const [db, coll] = refs(place), name = nameOf(key), id = `${place} ${name}`;
  D.building.add(id);
  say(`Building index ${name}.`);
  cmd(db, { createIndexes: coll, indexes: [{ key, name, ...more }] }).then(() => say(`Index ${name} is ready.`), e => ask("The index was not created", `<p>${esc(e.message)}</p>`, "Close", () => {})).finally(() => { D.building.delete(id); if (!dlg.open && side.hidden && ["collections", "databases", "slow-queries"].includes(where())) again() });
}

// ---- what buttons do ----
const same = d => ({ _id: { $eq: d.get("_id") } });
/** Turns to another collection, of which nothing that was set or loaded for the one before it holds. */
const select = (db, coll) => {
  [S.db, S.coll] = [db, coll];
  Object.assign(S, { tab: "documents", filter: "", sort: "", from: [] });
  D.piped = D.stats = D.rows = null;
};
const newId = () => { const b = crypto.getRandomValues(new Uint8Array(12)); new DataView(b.buffer).setUint32(0, Date.now() / 1000); return new Id(hex(b)) };
Object.assign(ACT, FILE_ACTS, STORAGE_ACTS, BUCKET_ACTS, {
  reload: () => again(),
  range: a => { S.range = a; S.paused = false; draw(); if (a !== "live") load(true, pollPast) },
  pause: () => { S.paused = !S.paused; draw() },
  copy: a => navigator.clipboard?.writeText(a).then(() => say("Copied."), () => say("Your browser didn't allow copying. Select the text instead.")) ?? say("Browsers only copy over an encrypted connection. Select the text instead."),
  cancel: () => dlg.close(),
  close: () => leaveSide(),
  goto: a => { dlg.close(); location.hash = a },
  gobucket: a => { dlg.close(); openBucket(a); return toBucket() },
  s3use: () => { dlg.close(); return toBuckets("use") },
  whole: (_, b) => { b.textContent = b.closest(".doc").classList.toggle("whole") ? "Show less" : "Show all" },
  shape: a => { S.shape = a; draw() },
});
Object.assign(FORMS, FILE_FORMS, STORAGE_FORMS, BUCKET_FORMS);
const act = async (name, arg, b) => { try { await ACT[name](arg, b) } catch (e) { say(e.message); if (!(e instanceof Refused)) console.error(e) } };

/** What leaves the page as it is, so that a panel with something unsaved can stay open. */
const HARMLESS = new Set(["copy", "search", "connect", "account", "aboutserver", "fold", "menu", "cancel"]);
document.addEventListener("click", e => {
  const b = e.target.closest('[data-act],a[href^="#"],button:not([type=button])');
  if (!b || b.disabled || HARMLESS.has(b.dataset.act) || b.closest("#side,#dlg") || pop.contains(b) && side.contains(popFrom) || !unsaved() && !(keptForm() && (b.hash || b.closest(".tabs,.top")))) return;
  e.preventDefault(); e.stopPropagation();
  leaveSide(() => b.dataset.act ? act(b.dataset.act, b.dataset.arg, b) : b.hash ? location.hash = b.hash : b.form?.requestSubmit());
}, true);
document.addEventListener("click", e => { const b = e.target.closest("[data-act]"); if (b && !b.disabled) act(b.dataset.act, b.dataset.arg, b) });
document.addEventListener("keydown", e => { if (e.key?.toLowerCase() === "b" && (e.metaKey || e.ctrlKey) && inside() && !dlg.open) { e.preventDefault(); ACT.fold(); return } if (e.key?.toLowerCase() === "k" && (e.metaKey || e.ctrlKey)) { e.preventDefault(); openSearch(); return } if (e.target.id === "q") return searchKey(e); if (e.key === "Escape" && !dlg.open) { if ($(".shell.open")) closeNav(true); else if (!side.hidden) { e.preventDefault(); leaveSide() } } if ((e.key === "Enter" || e.key === " ") && e.target.matches("tr[data-act],pre[data-act]")) { e.preventDefault(); e.target.click() } });
document.addEventListener("submit", async e => {
  e.preventDefault();
  const form = e.target, f = new FormData(form);
  if (form.closest("dialog")) { const done = dlg.done; if (await submit(form, () => done(f)) && form.isConnected) dlg.close() }
  else if ($(".err", form)) submit(form, () => FORMS[form.dataset.form](f));
  else FORMS[form.dataset.form](f);
});
document.addEventListener("change", e => { if (e.target.matches("[data-pick]")) act("open", e.target.value); if (e.target.matches("[data-change]")) act(e.target.dataset.change, e.target.value); if (e.target.matches("[data-write]")) $(".acts", e.target.closest(".place")).hidden = e.target.value !== "own" });
document.addEventListener("input", e => { if (e.target.id === "treeq") sift(e.target) });
for (const t of ["pointermove", "pointerdown"]) document.addEventListener(t, e => point(e.target, e.clientX, e.clientY));
document.addEventListener("click", e => { if (e.target.matches(".shell.open")) closeNav(true); if (e.target.id === "shade") leaveSide(); if (e.target === dlg && dlg.className) dlg.close() });
addEventListener("hashchange", e => {
  if (!unsaved() && !keptForm()) return go();
  const to = location.hash; // Back, or an address typed by hand: it waits for the answer
  history.pushState(null, "", e.oldURL);
  leaveSide(() => { location.hash = to });
});
addEventListener("beforeunload", e => { if (unsaved() || keptForm()) e.preventDefault() });
let wide = innerWidth;
addEventListener("resize", () => { if (wide !== innerWidth) { wide = innerWidth; $$(".chart").forEach(chart) } });

// once a second, not before the last answers are here, and not at all in a hidden tab
let n = 0, busy = false;
setInterval(async () => {
  const v = V[where()];
  if (document.hidden || busy || !v.tick || D.shown !== where() || D.fail && D.fail.code !== "gone") return;
  busy = true;
  try { await Promise.all(v.tick(++n)); if (D.fail) { D.fail = null; draw() } else if (v === V[where()]) v.show() }
  catch (e) { if (e.code === "gone" && !D.fail) { D.fail = e; draw() } }
  busy = false;
}, 1000);
api("state").then(r => { ME = r; go() }, e => { ME = { failed: e.message }; draw() });


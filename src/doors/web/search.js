"use strict";
// The menu that Ctrl K opens: every page, collection, bucket and command by a part of its name, and documents by their _id. The right half
// shows what is chosen before it is opened. (What it is made of is in a function of its own, because all scripts share their names.)

const { openSearch, searchKey, atPage } = (() => {
for (const [k, v] of Object.entries({
  fields: '<path d="M4 6h10M4 12h16M4 18h7"/>', index: '<path d="M13 3L5 14h6l-1 7 8-11h-6z"/>',
  plus: '<path d="M12 5v14M5 12h14"/>', link: '<path d="M10 14a4.5 4.5 0 0 0 6.4 0l3-3a4.5 4.5 0 0 0-6.4-6.4l-1 1M14 10a4.5 4.5 0 0 0-6.4 0l-3 3a4.5 4.5 0 0 0 6.4 6.4l1-1"/>',
  up: '<path d="M12 19V5M6 11l6-6 6 6"/>', down: '<path d="M12 5v14M6 13l6 6 6-6"/>', enter: '<path d="M20 5v6a3 3 0 0 1-3 3H5M9 10l-4 4 4 4"/>', right: '<path d="M5 12h14M13 6l6 6-6 6"/>',
  doc: '<path d="M8 4c-2 0-2.5 1-2.5 2.5v3C5.5 11 5 12 3.5 12 5 12 5.5 13 5.5 14.5v3C5.5 19 6 20 8 20M16 4c2 0 2.5 1 2.5 2.5v3c0 1.5.5 2.5 2 2.5-1.5 0-2 1-2 2.5v3c0 1.5-.5 2.5-2.5 2.5"/>', copy: '<rect x="8.5" y="8.5" width="12" height="12" rx="2"/><path d="M15.5 8.5v-3a2 2 0 0 0-2-2h-8a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h3"/>', done: '<path d="M4.5 12.5l5 5L20 7"/>',
})) SIGNS[k] ??= v;

/** What a page is for, and other words that people look for it by. */
const ABOUT = {
  overview: ["How the server is doing right now, and what needs you.", "home dashboard health"],
  metrics: ["Charts of up to 30 days: operations, speed, network and the machine.", "charts graphs monitoring cpu memory latency"],
  logs: ["What the server wrote down: warnings, errors, and who came.", "log messages errors warnings events"],
  console: ["A shell like mongosh: type commands and see what comes back.", "shell mongosh terminal command repl query script"],
  alerts: ["Get told by email, Slack or webhook when something is wrong.", "notifications email slack webhook smtp disk backup member down"],
  databases: ["Every database with its size, and the collections in it.", "db size"],
  collections: ["Find, add and change documents. Pipelines, fields and indexes.", "documents docs data query find insert update delete remove drop aggregate"],
  "slow-queries": ["What took long, why, and the index that would help.", "performance profiler index explain"],
  connections: ["Which programs are connected, and what runs now.", "clients operations kill"],
  buckets: ["Stored files, the keys of programs, and how storage is doing.", "files s3 storage objects r2 replication live copies another server"],
  targets: ["Queues, databases and addresses that are told when files change.", "events notifications webhook kafka redis postgresql rabbitmq amqp queue arn sqs"],
  users: ["Who may sign in, and what they may do.", "roles password permissions access reach audit"],
  "api-keys": ["Keys for programs that use the database over HTTP.", "http token rest worker"],
  agents: ["AI agents: what each may see and change, and what waits for you.", "ai mcp claude cursor approve"],
  replication: ["The members of the replica set, and how far behind they are.", "replica set secondary primary"],
  sharding: ["Shards, the balancer, and where each collection and database is.", "shard cluster router chunk zone scale"],
  changes: ["Who changed what, and when.", "audit history trail who changed"],
  backups: ["Continuous backup, copies to folders, and restoring.", "backup restore snapshot copy dump recovery point in time"],
  server: ["Settings, disk, certificate and drives.", "settings version tls drives security"],
  account: ["Password, two-step sign-in and appearance.", "profile settings theme dark light password two-step 2fa sign out"],
};
/** Commands: name, what it does, other words for it, its sign, what runs, and whether there is a use for it here. */
const COMMANDS = [
  ["connect", "Connect a program", "The address, with steps for your language, the shell, files, HTTP and AI agents.", "connection string uri driver mongosh compass code", "link", () => openConnect()],
  ["uri", "Copy the connection string", "The address of this server, for any MongoDB driver.", "uri address url", "copy", () => ACT.copy(uri("<password>"))],
  ["backup", "Back up now", "A backup of the server, from the page Backups.", "backup copy dump save snapshot", "download", () => { if (V.backups) return void (location.hash = "backups"); S.servertab = "backup"; if (where() === "server") draw(); else location.hash = "server" }],
  ["coll", "New collection", "In a database that is there, or in a new one.", "create add database", "plus", () => ACT.newcoll()],
  ["bucket", "New bucket", "A place for files, beside the database.", "create add s3 storage", "plus", () => atPage("buckets", "newbucket", () => F.all = "buckets"), () => F.makes],
  ["policy", "New policy for buckets", "What keys, users and groups may do with files, in the words of S3.", "create add permissions access iam group folder", "shield", () => atPage("buckets", "grnewpol", () => F.all = "access"), () => ME.auth],
  ["user", "Add a user", "A name and a password, and what they open.", "create new role access", "plus", () => atPage("users", "adduser"), () => ME.auth],
  ["reach", "See who can reach a database", "Every user, key and agent that can read or change it, and through which role.", "who access audit permissions rights reach effective", "users", () => { location.hash = "reach" }, () => ME.auth],
  ["role", "New role", "Permissions on databases and collections, to give to users.", "create add custom permissions access rbac", "plus", () => atPage("roles", "newrole"), () => ME.auth],
  ["function", "New function for files", "A program of yours that changes files as they are read.", "create add object lambda webhook transform", "plus", () => atPage("buckets", "fnnew", () => F.all = "functions"), () => ME.auth],
  ["key", "New API key", "For a program that uses the database over HTTP.", "create add token", "plus", () => atPage("api-keys", "newkey"), () => ME.auth],
  ["agent", "New agent", "A key for an AI agent, with what it may see and change.", "create add mcp ai claude", "plus", () => atPage("agents", "newagent"), () => ME.auth],
  ["theme", "Change between light and dark", "This browser remembers what you choose.", "theme mode appearance colour color", "moon", () => ACT.theme()],
  ["import", "Import documents", "A JSON or CSV file, into the collection you are looking at.", "upload file load csv json", "upload", () => atPage("collections", "ximport"), () => !!S.coll],
  ["csv", "Download the metrics", "What the charts show, as a CSV file for a spreadsheet.", "export csv excel", "metrics", () => atPage("metrics", "savemetrics")],
  ["out", "Sign out", "Ends your sign-in in this browser.", "logout leave exit", "out", () => ACT.signout(), () => ME.auth],
];
/** Goes to a page, and once it is there does what one of its buttons does. */
async function atPage(page, act, first) {
  first?.();
  if (where() !== page) location.hash = page; else if (first) await again();
  for (let i = 0; i < 200 && D.shown !== page; i++) { await new Promise(r => setTimeout(r, 25)); if (i && where() !== page) return }
  if (D.shown === page && !D.fail && !dlg.open) return ACT[act]();
}

/** `all`: everything it can lead to. `seen`: what the right half has learned, by the id of what it is about. `scope`: one kind only. */
const Q = { all: [], hits: [], now: 0, scope: "", seen: {}, docs: null, turn: 0, wait: 0 };
const SIGN_OF = { "": "search", command: "enter", page: "panel", coll: "collections", bucket: "buckets" };
const KINDS_OF = { command: "Commands", page: "Pages", coll: "Collections", bucket: "Buckets" }, MOST_OF = { command: 4, page: 5, coll: 6, bucket: 5 }, MOST_HITS = 100;
/** Each has: id, kind, name, what stands beside it, sign, other words, and what choosing it does. */
function places() {
  const colls = Object.entries(D.colls).flatMap(([db, all]) => HIDDEN.has(db) || !D.dbs.includes(db) ? [] : all.map(c => ({ kind: "coll", id: `coll:${db}.${c.name}`, name: c.name, by: db, sign: "collections", words: "", run: () => ACT.open(`${db}.${c.name}`), db, coll: c.name, view: c.type === "view", plain: c.type === "collection", n: c.count })));
  return [
    ...COMMANDS.filter(c => !c[6] || c[6]()).map(([id, name, about, words, sign, run]) => ({ kind: "command", id: `command:${id}`, name, sign, words, about, run })),
    ...Object.entries(NAV).filter(([k]) => ABOUT[k] && V[k]).map(([k, name]) => ({ kind: "page", id: `page:${k}`, name, by: Object.keys(GROUPS).find(g => GROUPS[g].includes(k)) || "", sign: k, words: ABOUT[k][1], about: ABOUT[k][0], run: () => { location.hash = k } })),
    ...colls, ...(F.buckets || []).map(b => ({ kind: "bucket", id: `bucket:${b.name}`, name: b.name, sign: "buckets", words: "", made: b.at, run: () => { openBucket(b.name); return toBucket() } })),
  ];
}
/** Whether two words differ by one letter: a wrong one, one too many or too few, or two that changed places. */
function nearly(a, b) {
  if (Math.abs(a.length - b.length) > 1) return false;
  let i = 0; while (i < a.length && a[i] === b[i]) i++;
  const x = a.slice(i), y = b.slice(i);
  return x.slice(1) === y.slice(1) || x.slice(1) === y || x === y.slice(1) || x[0] === y[1] && x[1] === y[0] && x.slice(2) === y.slice(2);
}
/** How well a word fits a name: as a whole word, at the beginning, at that of a word in it, or anywhere. `loose`: with a typing error, or letter by
 *  letter. Null: not at all. `at`: which letters. */
function fits(word, name) {
  const low = name.toLowerCase(), run = i => Array.from({ length: word.length }, (_, k) => i + k), ends = i => !/[a-z0-9]/.test(low[i + word.length] || " ");
  if (low.startsWith(word)) return { n: low === word ? 120 : ends(0) ? 112 : 100, at: run(0) };
  for (let i = low.indexOf(word); i >= 0; i = low.indexOf(word, i + 1)) if (/[^a-z0-9]/.test(low[i - 1]) || /[a-z]/.test(name[i - 1]) && /[A-Z]/.test(name[i])) return { n: ends(i) ? 90 : 80, at: run(i) };
  if (low.includes(word)) return { n: 50, at: run(low.indexOf(word)) };
  if (word.length < 3) return null;
  if (word.length > 3 && low.split(/[^a-z0-9]+/).some(w => nearly(word, w) || nearly(word, w.slice(0, word.length)))) return { n: 25, loose: true, at: [] };
  const at = [];
  for (const c of word) { const i = low.indexOf(c, at.length ? at.at(-1) + 1 : 0); if (i < 0) return null; at.push(i) }
  return at.at(-1) - at[0] < word.length * 2 ? { n: 20, loose: true, at } : null;
}
function score(p, words) {
  let n = 0, loose = false; const at = [];
  for (const w of words) {
    const own = fits(w, p.name), by = p.by && fits(w, p.by), more = p.words.split(" ").some(x => x.startsWith(w)), best = Math.max(own?.n || 0, by ? by.n * .5 : 0, more ? 30 : 0);
    if (!best) return null;
    if (best < 30) loose = true;
    if (own && !(own.loose && best >= 30)) at.push(...own.at);
    n += best;
  }
  return { ...p, score: n / words.length - (at.length ? p.name.length / 100 : 1 / (2 + Number(p.n || 0))), loose, at: new Set(at) };
}
const TABS_OF = { indexes: "Indexes", fields: "Fields" };
/** All that fits, the best first. What fits only loosely comes when nothing else does. "orders indexes" leads to that tab of the collection. */
function fitting(of, words) {
  let all = of.map(p => score(p, words)).filter(Boolean);
  const w = words.length > 1 && words.find(w => w.length > 2 && Object.keys(TABS_OF).some(t => t.startsWith(w))), tab = w && Object.keys(TABS_OF).find(t => t.startsWith(w));
  if (tab) all.push(...of.filter(p => p.kind === "coll" && !(p.view && tab === "indexes")).map(p => score(p, words.filter(x => x !== w))).filter(Boolean).map(p => ({ ...p, id: `${p.id} ${tab}`, tab: TABS_OF[tab], sign: tab === "indexes" ? "index" : "fields", run: atTab(p, tab), score: p.score + 1 })));
  if (all.some(p => !p.loose)) all = all.filter(p => !p.loose);
  return all.sort((a, b) => b.score - a.score);
}
const recent = () => { try { return JSON.parse(localStorage.getItem("recent")) || [] } catch { return [] } };
const keepRecent = p => { if (p.kind !== "doc" && !p.tab) try { localStorage.setItem("recent", JSON.stringify([p.id, ...recent().filter(id => id !== p.id)].slice(0, 6))) } catch { } };
/** What was typed without the sign in front that asks for commands only. */
const bare = q => q.replace(/^\s*>/, "");
const scopeOf = q => /^\s*>/.test(q) ? "command" : Q.scope;
const wordsOf = q => bare(q).toLowerCase().split(/[\s./]+/).filter(Boolean);
/** What to show, in groups. The best kind comes first; with nothing typed, what was opened last. */
function found(q) {
  const words = wordsOf(q), scope = scopeOf(q), of = scope ? Q.all.filter(p => p.kind === scope) : Q.all;
  const groups = [], add = (title, all, most, kind) => { if (all.length) groups.push({ title, all: all.slice(0, most), more: kind && all.length > most ? all.length : 0, kind }) };
  const docs = Q.docs?.q === q.trim() && !scope ? Q.docs.all : [];
  if (isId(q)) add("Documents", docs, 5);
  if (!words.length && !scope) add("Recent", recent().map(id => of.find(p => p.id === id)).filter(Boolean), 4);
  const last = new Set(groups.flatMap(g => g.all.map(p => p.id)));
  const fit = words.length ? fitting(of, words) : of.filter(p => !last.has(p.id));
  const kinds = Object.keys(KINDS_OF).map(k => [k, fit.filter(p => p.kind === k)]);
  if (words.length) kinds.sort((a, b) => (b[1][0]?.score || 0) - (a[1][0]?.score || 0));
  for (const [k, all] of kinds) add(KINDS_OF[k], all, scope ? MOST_HITS : words.length ? 6 : MOST_OF[k], k);
  if (!isId(q)) add("Documents", docs, 5);
  return groups;
}
const marked = (name, at) => !at?.size ? esc(plain(name)) : [...name].reduce(([o, i], c) => [o + (at.has(i) ? `<mark>${esc(plain(c))}</mark>` : esc(plain(c))), i + c.length], ["", 0])[0].replaceAll("</mark><mark>", "");
function drawHits() {
  const q = $("#q").value, groups = found(q), words = wordsOf(q), scope = scopeOf(q), counts = {};
  for (const p of words.length ? fitting(Q.all, words) : Q.all) counts[p.kind] = (counts[p.kind] || 0) + 1;
  const was = Q.hits[Q.now]?.id;
  for (const g of groups) if (g.more && !scope) g.all.push({ kind: "more", id: `more:${g.kind}`, name: `Show all ${num(g.more)}`, sign: "down", of: g.kind });
  Q.hits = groups.flatMap(g => g.all);
  Q.now = Math.max(0, Q.keep ? Q.hits.findIndex(p => p.id === was) : 0); Q.keep = false;
  let i = 0;
  const row = p => `<div role="option" class="hit${p.kind === "more" ? " more" : ""}" id="hit${i}" data-hit="${i}" aria-selected="${i++ === Q.now}"><span class="pic">${sign(p.sign)}</span><span class="name"><span class="cut" title="${esc(p.name)}">${marked(p.name, p.at)}</span>${p.tab ? `<span class="tab">${sign("next")}${p.tab}</span>` : ""}${p.by ? `<span class="by cut">${esc(plain(p.by))}</span>` : ""}</span>${p.kind === "coll" && !p.tab ? `<span class="count">${p.view ? "View" : p.n != null ? num(p.n) : ""}</span>` : ""}${stepsOf(p).length ? `<button type="button" class="only ghost peeks" tabindex="-1" data-act="peekhit" data-arg="${i - 1}" aria-label="More about ${esc(plain(p.name))}">${sign("more")}</button>` : ""}<kbd aria-hidden="true">${sign("enter")}</kbd></div>`;
  $("#hits").innerHTML = groups.map(g => `<div role="group" aria-label="${g.title}"><h3 aria-hidden="true">${g.title}</h3>${g.all.map(row).join("")}${g.more && scope ? `<p class="help">And ${num(g.more - g.all.length)} more. Type a part of the name.</p>` : ""}</div>`).join("")
    || `<div class="none"><span class="pic">${sign("search")}</span><b>${Q.docs?.busy ? "Looking for this document" : bare(q).trim() ? `Nothing matches “${esc(plain(bare(q).trim().slice(0, 40)))}”` : "Nothing here yet"}</b><p class="help">${Q.docs?.busy ? "In all collections, by its _id." : "Try a part of a name, or the whole _id of a document."}</p>${Q.scope && !Q.docs?.busy ? btn("scope", "Search everything", "small") : ""}</div>`;
  put("scopes", [["", "Everything"], ...Object.entries(KINDS_OF)].map(([k, t]) => `<button type="button" data-act="scope" data-arg="${k}" aria-pressed="${scope === k}">${sign(SIGN_OF[k])}<b>${t}</b><span>${num(k ? counts[k] || 0 : Object.values(counts).reduce((a, n) => a + n, 0))}</span></button>`).join(""));
  $(".halves", dlg).classList.toggle("alone", !Q.hits.length);
  $("#found").textContent = many(Q.hits.filter(p => p.kind !== "more").length, "result");
  chosen();
}
/** The highlight, and the right half that goes with it. */
function chosen(scroll) {
  $$(".hit", dlg).forEach((h, i) => h.setAttribute("aria-selected", i === Q.now));
  const h = $("#hit" + Q.now), p = Q.hits[Q.now];
  if (h) $("#q").setAttribute("aria-activedescendant", h.id); else $("#q").removeAttribute("aria-activedescendant");
  if (scroll) { if (Q.now) h?.scrollIntoView({ block: "nearest" }); else $("#hits").scrollTop = 0 }
  drawPeek(p);
  clearTimeout(Q.wait);
  if (p && !Q.seen[p.id] && LEARN[p.kind]) Q.wait = setTimeout(async () => { const r = await may(LEARN[p.kind](p)).catch(() => null); Q.seen[p.id] = r || {}; if ($("#q") && Q.hits[Q.now]?.id === p.id) drawPeek(p) }, 90);
}

// ---- the right half ----
/** What it asks the server for, once for each. */
const LEARN = {
  coll: async p => {
    const [stats, one] = await Promise.all([p.view ? null : may(look(p.db, { collStats: p.coll })), may(api("look", { find: p.coll, limit: 1, ...p.view ? {} : { sort: { $natural: -1 } }, maxTimeMS: 2000, $db: p.db }, ["firstBatch"]).then(answered))]);
    return { stats, doc: one?.cursor.firstBatch[0] };
  },
  bucket: async p => { Q.stored ??= may(look("admin", { filesStatus: 1 })); return { stats: (await Q.stored)?.buckets?.find(b => b.name === p.name) } },
};
const lines = all => `<dl>${all.filter(Boolean).map(([k, v]) => `<dt>${k}</dt><dd>${v ?? '<i class="wait"></i>'}</dd>`).join("")}</dl>`;
const step = (s, t, run) => ({ s, t, run });
const atTab = (p, tab) => () => { ACT.open(`${p.db}.${p.coll}`); S.tab = tab };
/** What else can be done with it, beside opening it. */
function stepsOf(p) {
  if (p.kind === "coll") return [step("collections", "Documents", p.run), step("fields", "Fields", atTab(p, "fields")), ...p.view ? [] : [step("index", "Indexes", atTab(p, "indexes"))], step("link", "Connect a program to it", () => openConnect("db", p))];
  if (p.kind === "bucket") return [step("files", "Files", p.run), step("server", "Settings", () => { openBucket(p.name); return toBucket("settings") }), step("link", "Connect a program to it", () => openConnect("files", { bucket: p.name }))];
  return [];
}
function drawPeek(p) {
  const e = $("#peek"), r = p && Q.seen[p.id], s = r?.stats;
  e.hidden = !p; $(".what-else", dlg).hidden = !p || !stepsOf(p).length;
  if (!p) return;
  if (p.kind === "more") { e.innerHTML = `<div class="what"><span class="pic">${sign("down")}</span><div><h3>${KINDS_OF[p.of]}</h3><p class="help">Shows only these</p></div></div>`; return }
  const code = d => { const t = show(d, true); return `<pre class="peekdoc ${t.split("\n").length > 7 ? "long" : ""}">${paint(t.slice(0, 1500))}</pre>` };
  const more = { coll: () => (p.view ? '<p class="help">A view: a pipeline over another collection.</p>' : lines([["Documents", s ? num(s.count ?? 0) : r ? "Not known" : p.n != null ? num(p.n) : null], ["Data", s ? size(s.size) : r ? "Not known" : null], ["Indexes", s ? `${num(s.nindexes)} · ${size(s.totalIndexSize)}` : r ? "Not known" : null]])) + (r?.doc ? `<h4>${p.view ? "A document" : "Last document"}</h4>${code(r.doc)}` : ""),
    bucket: () => lines([["Files", s ? (s.files == null ? "Counting" : num(s.files)) : r ? "Not known" : null], ["Size", s ? (s.bytes == null ? "Counting" : size(s.bytes)) : r ? "Not known" : null], p.made && ["Created", day(p.made)]]),
    doc: () => code(p.doc) }[p.kind]?.() || (/^command:(connect|uri)$/.test(p.id) ? `<p class="help">${p.about}</p><code class="uri">${esc(uri("<password>"))}</code>` : "") || `<p class="help">${p.about}</p>`;
  const kind = p.kind === "coll" ? `${p.view ? "View" : "Collection"} in ${esc(plain(p.db))}` : p.kind === "doc" ? `Document in ${esc(plain(p.by))}` : p.kind === "page" ? p.by ? `Page in ${p.by}` : "Page" : { command: "Command", bucket: "Bucket" }[p.kind], verb = p.kind === "command" ? "Run" : "Open";
  const all = stepsOf(p).filter(x => x.run !== p.run);
  e.innerHTML = `<div class="what">${btn("unpeek", sign("next"), "only ghost unpeek")}<span class="pic">${sign(p.sign)}</span><div><h3 class="cut" title="${esc(p.name)}">${esc(plain(p.name))}</h3><p class="help cut">${kind}</p></div></div><div class="peekin">${more}</div>
<div class="steps"><button type="button" class="main" data-step="open">${verb}<kbd aria-hidden="true">${sign("enter")}</kbd></button>${all.map(x => `<button type="button" data-step="${stepsOf(p).findIndex(y => y.t === x.t)}">${sign(x.s)}<span>${x.t}</span></button>`).join("")}</div>`;
  $(".unpeek", e).ariaLabel = "Back to the results";
}

// ---- a document by its _id ----
const isId = q => /^[0-9a-f]{24}$/i.test(q.trim());
/** Looks in each collection for the text as an ObjectId, a text and a number, once the person stops typing. That takes only the index of _id. */
async function findDoc(q) {
  const mine = ++Q.turn, id = q.trim(), all = Q.all.filter(p => p.kind === "coll" && p.plain).slice(0, 200), hits = [];
  if (id.length < 3 && !/^\d+$/.test(id) || id.length > 200) { Q.docs = null; return }
  Q.docs = { busy: isId(id) };
  if (!isId(id)) await new Promise(r => setTimeout(r, 250));
  const of = [id, ...isId(id) ? [new Id(id.toLowerCase())] : [], .../^-?\d{1,15}$/.test(id) ? [Number(id)] : []];
  // a few at a time: they are quick, but there can be many
  for (let i = 0; i < all.length && hits.length < 5; i += 8) {
    if (mine !== Q.turn || !$("#q")) return;
    await Promise.all(all.slice(i, i + 8).map(async p => {
      const r = await may(api("look", { find: p.coll, filter: { _id: { $in: of } }, limit: 1, maxTimeMS: 2000, $db: p.db }, ["firstBatch"]).then(answered)).catch(() => null), doc = r?.cursor.firstBatch[0];
      if (doc) hits.push({ kind: "doc", id: `doc:${p.id}`, name: id, by: `${p.db}.${p.coll}`, sign: "doc", doc, run: () => { ACT.open(`${p.db}.${p.coll}`); S.filter = `{ _id: ${show(doc.get("_id"))} }` } });
    }));
  }
  if (mine !== Q.turn || !$("#q")) return;
  Q.docs = { q: id, all: hits.slice(0, 5) };
  if (hits.length || isId(id)) { Q.keep = Q.hits.length > 0; drawHits() }
}

// ---- opening it, and its keys ----
async function openSearch() {
  if (dlg.classList.contains("find-all") && dlg.open) return dlg.close();
  if (!inside() || dlg.open) return;
  Object.assign(Q, { all: places(), hits: [], now: 0, scope: "", seen: {}, docs: null, stored: undefined, keep: false });
  const key = (k, t, cls = "") => `<span class="${cls}">${k.map(s => `<kbd>${SIGNS[s] ? sign(s) : s}</kbd>`).join("")}${t}</span>`;
  dlg.innerHTML = `<div class="ask-all">${sign("search")}<input id="q" placeholder="${innerWidth > 760 ? "Search pages, collections, buckets and commands" : "Search or run a command"}" aria-label="Search" autocomplete="off" autocapitalize="off" spellcheck="false" enterkeyhint="go" role="combobox" aria-expanded="true" aria-controls="hits" aria-autocomplete="list"><button type="button" class="only ghost wipe" data-act="wipe" aria-label="Empty the field" hidden>${sign("close")}</button><button type="button" class="esc ghost" data-act="cancel" aria-label="Close"><kbd>Esc</kbd><span>Cancel</span></button></div>
<div class="halves"><div id="scopes" role="group" aria-label="Kind"></div><div id="hits" role="listbox" aria-label="Results"></div><div id="peek" role="group" aria-label="About the chosen result"></div></div>
<div class="keys" aria-hidden="true">${key(["up", "down"], "Select")}${key(["enter"], "Open")}${key(["right"], "Actions", "what-else")}<span class="tipid">${key(["&gt;"], "Commands only")}<span>Paste an _id to find its document</span></span></div><p id="found" class="hidden" role="status"></p>`;
  dlg.className = "find-all"; dlg.setAttribute("aria-label", "Search and commands"); dlg.showModal(); drawHits(); $("#q").focus();
  // names that no page has asked for yet
  await Promise.all([formNames().catch(() => {}), F.buckets ? null : may(askFiles("buckets").catch(() => null)).then(r => { if (r) { F.buckets = r.buckets; F.writes = r.writes } })]);
  if ($("#q")) { Q.all = places(); Q.keep = Q.now > 0; const at = $("#hits").scrollTop; drawHits(); $("#hits").scrollTop = at; if ($("#q").value) findDoc($("#q").value) }
}
function runHit(p, run = p?.run) { if (!p) return; if (p.kind === "more") return SEARCH_ACTS.scope(p.of); keepRecent(p); dlg.close(); act("run", run) }
function searchKey(e) {
  const d = { ArrowDown: 1, ArrowUp: -1, PageDown: 8, PageUp: -8 }[e.key], n = Q.hits.length;
  if (d && n) { e.preventDefault(); Q.now = Math.abs(d) > 1 ? Math.max(0, Math.min(n - 1, Q.now + d)) : (Q.now + d + n) % n; chosen(true) }
  else if (e.key === "Enter" && !e.isComposing) { e.preventDefault(); runHit(Q.hits[Q.now]) }
  else if (e.key === "ArrowRight" && e.target.selectionStart === e.target.value.length && $("#peek").checkVisibility()) { const to = $(".steps button:not(.main)", dlg) || $(".steps button", dlg); if (to) { e.preventDefault(); to.focus() } }
  else if (e.key === "Backspace" && !e.target.value && Q.scope) SEARCH_ACTS.scope("");
}
const SEARCH_ACTS = {
  search: openSearch,
  wipe: () => { const q = $("#q"); q.value = ""; q.dispatchEvent(new Event("input", { bubbles: true })); q.focus() },
  /** On a phone, what is known of a result and what can be done with it take the place of the list. */
  peekhit: i => { Q.now = +i; chosen(); dlg.classList.add("peeking"); $(".steps button", dlg)?.focus() },
  unpeek: () => { dlg.classList.remove("peeking"); $("#q").focus() },
  run: f => f(),
  scope: k => { const q = $("#q"), only = scopeOf(q.value) !== Q.scope; if (only) q.value = bare(q.value); Q.scope = Q.scope === k && !only ? "" : k; dlg.classList.remove("peeking"); Q.now = 0; drawHits(); $("#hits").scrollTop = 0; $("#q").focus() },
};
document.addEventListener("click", e => {
  if (!dlg.classList.contains("find-all")) return;
  if (e.target.closest?.("[data-act]")) return;
  const h = e.target.closest?.("[data-hit]"), s = e.target.closest?.("[data-step]"), p = Q.hits[h ? +h.dataset.hit : Q.now];
  if (h) runHit(p); else if (s) runHit(p, s.dataset.step === "open" ? p?.run : stepsOf(p)[s.dataset.step].run);
});
// (not when the list moves under a pointer that rests)
document.addEventListener("pointermove", e => { const h = e.pointerType === "mouse" && (e.movementX || e.movementY) && e.target.closest?.("[data-hit]"); if (h && +h.dataset.hit !== Q.now) { Q.now = +h.dataset.hit; chosen() } });
document.addEventListener("keydown", e => {
  if (!e.target.matches?.("[data-step]")) return;
  const all = $$("[data-step]", dlg), i = all.indexOf(e.target), d = { ArrowDown: 1, ArrowUp: -1 }[e.key];
  if (d) { e.preventDefault(); all[(i + d + all.length) % all.length].focus() }
  if (e.key === "ArrowLeft") { e.preventDefault(); $("#q").focus() }
  if (e.key !== " " && [...e.key].length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) $("#q").focus(); // who types goes on searching
});
document.addEventListener("input", e => { if (e.target.id === "q") { Q.now = 0; dlg.classList.remove("peeking"); $(".wipe", dlg).hidden = !e.target.value; findDoc(e.target.value); drawHits(); $("#hits").scrollTop = 0 } });
Object.assign(ACT, SEARCH_ACTS);
return { openSearch, searchKey, atPage };
})();

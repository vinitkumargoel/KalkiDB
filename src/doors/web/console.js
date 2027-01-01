"use strict";
// The page Console: a shell like mongosh in the browser. A line goes to the server, which runs it with the rights of who has signed in,
// see src/terminal/shell/console.rs. Variables, `use` and `it` last until the session is closed.
(() => {
/** What is kept of what was said, and of the lines that were typed. */
const SAID = 200, TYPED = 100;
/** Lines that may hold a password are not kept, to be brought back by a later key. */
const SECRET = /pwd|password|createUser|updateUser|\.auth\b/i;
const C = { id: "", owner: "", db: "", said: [], typed: [], at: 0, draft: "", running: null, used: false, view: "colls", names: [], count: 0 };
const newSession = () => { C.id = hex(crypto.getRandomValues(new Uint8Array(12))); C.used = false };
/** The database to begin with: the one that was looked at last, else the first there is. */
const firstDb = () => S.db || D.dbs.find(d => !HIDDEN.has(d)) || "test";
/** Another person at this tab gets nothing of what the one before has seen or typed. */
function whose() {
  const who = ME.user ? `${ME.user}@${ME.db}` : "";
  if (C.id && C.owner === who) return;
  C.running?.abort();
  Object.assign(C, { owner: who, db: firstDb(), said: [], typed: [], at: 0, draft: "", running: null, names: [] });
  newSession();
}
async function send(doc, signal) {
  let r, body;
  try {
    r = await fetch(`/api/console?${asMe()}`, { method: "POST", headers: { "Content-Type": "application/bson" }, body: encode({ id: C.id, db: C.db, ...doc }), signal });
    body = new Uint8Array(await r.arrayBuffer());
  } catch (e) { if (e.name === "AbortError") throw e; throw new Refused("Can't reach the server. Check that it is running.", "gone") }
  if (r.ok) return answered(decode(body));
  await notMe(r.status);
  throw new Refused(new TextDecoder().decode(body), r.status);
}

// ---- what it looks like ----
/** Lines of an answer that stand there at once; the rest comes with a button. */
const FOLD = 40;
const took = ms => ms < 1000 ? `${num(Math.max(1, ms))} ms` : `${num(ms / 1000, 1)} s`;
const lineCount = t => t.split("\n").length;
const output = s => {
  if (!s.out) return s.going ? "" : '<p class="con-note">Done, with nothing to show.</p>';
  const n = lineCount(s.out), folded = n > FOLD + 5 && !s.open, text = folded ? s.out.split("\n").slice(0, FOLD).join("\n") : s.out;
  return `<pre class="con-out${s.failed ? " bad-out" : ""}">${!s.failed && text.length < 60000 ? paint(text) : esc(text)}</pre>${n > FOLD + 5 ? btn("conopen", folded ? `Show all ${num(n)} lines` : "Show less", "small ghost con-open", s.id) : ""}`;
};
/** One line that was run: its text, how it went, and what came back. */
const entry = s => s.note ? `<p class="con-note con-mid">${esc(s.out)}</p>` : `<article class="con-entry ${s.going ? "going" : s.failed ? "failed" : "fine"}">
<header><span class="con-how">${s.going ? '<i class="con-spin"></i>' : icon(s.failed ? "bad" : "ok")}<span class="hidden">${s.going ? "Running" : s.failed ? "Failed" : "Done"}</span></span><pre class="con-line"><b>${esc(plain(s.db))}&gt;</b> ${paint(s.line)}</pre>
<span class="con-after"><span class="con-time" ${s.going ? 'id="con-time"' : ""}>${s.going ? "Running" : took(s.ms)}</span>${s.going ? "" : signBtn("conagain", "refresh", "Put it in the field again", s.id, "ghost small") + (s.out ? signBtn("concopy", "copy", "Copy the answer", s.id, "ghost small") : "")}</span></header>${output(s)}</article>`;
const STARTS = [["databases", "show dbs", "The databases and their sizes"], ["collections", "show collections", "What is in this database"], ["metrics", "db.stats()", "Documents, sizes and indexes"], ["console", "help", "All that can be typed here"]];
const nothing = () => `<div class="con-nothing"><span class="mark">${sign("console")}</span><h2>Run a command</h2><p class="help">The same language as mongosh, with your user's rights. Start with one of these, or type below.</p><div class="con-starts">${STARTS.map(([k, t, about]) => `<button type="button" data-act="conexample" data-arg="${esc(t)}">${sign(k)}<span><code>${esc(t)}</code><span class="help">${about}</span></span></button>`).join("")}</div></div>`;
const said = () => C.said.length || C.running ? [...C.said, ...C.running ? [C.running.item] : []].map(entry).join("") : nothing();
const runButton = () => C.running ? btn("constop", `${sign("close")}Stop`) : btn("conrun", `${sign("play")}Run`, "main");

// ---- the panel beside it: collections, what was typed, and commands to begin with ----
const userDbs = () => { const all = D.dbs.filter(d => !HIDDEN.has(d)); return all.includes(C.db) ? all : [C.db, ...all] };
const dbPick = () => `<select data-change="conuse" aria-label="Database" ${C.running ? "disabled" : ""}>${userDbs().map(d => `<option value="${esc(d)}" ${d === C.db ? "selected" : ""}>${esc(plain(d))}</option>`).join("")}</select>`;
/** A collection as one writes it in the shell. */
const ref = c => /^[A-Za-z_$][\w$]*(\.[A-Za-z_$][\w$]*)*$/.test(c) && !/^(stats|help|version|getCollection|runCommand|aggregate|watch)\b/.test(c) ? `db.${c}` : `db.getCollection(${JSON.stringify(c)})`;
const target = () => { const all = D.colls[C.db] || []; return ref((C.db === S.db && all.find(c => c.name === S.coll) || all[0])?.name || "orders") };
const READY = () => { const c = target(); return [
  ["Look", ["show dbs", "The databases and their sizes"], ["show collections", "The collections of this database"], ["db.stats()", "Sizes of this database"]],
  ["Read", [`${c}.find().limit(5)`, "Some documents"], [`${c}.find().sort({ _id: -1 }).limit(5)`, "The newest documents"], [`${c}.countDocuments({})`, "How many there are"], [`${c}.aggregate([\n  { $sample: { size: 3 } }\n])`, "A pipeline"]],
  ["Change", [`${c}.insertOne({ name: "heron" })`, "A new document"], [`${c}.updateOne({ name: "heron" }, { $set: { legs: 2 } })`, "Set a field of one document"], [`${c}.deleteOne({ name: "heron" })`, "Delete one document"]],
  ["Speed", [`${c}.getIndexes()`, "Its indexes"], [`${c}.find({ name: "heron" }).explain("executionStats")`, "How a query is answered"], ["show profile", "The newest slow commands"]],
  ["Server", ["db.serverStatus().connections", "Connections now"], ["db.currentOp()", "What runs now"], ["help", "All that can be typed"]],
] };
const VIEWS = { colls: "Collections", typed: "History", ready: "Examples" };
const item = (text, top, sub, right = "") => `<button type="button" data-act="conput" data-arg="${esc(text)}"><span>${top}${sub ? `<span class="help">${sub}</span>` : ""}</span>${right}</button>`;
function panel() {
  const colls = D.colls[C.db] || [], body = {
    colls: () => colls.length ? `<div class="con-list">${colls.map(c => item(`${ref(c.name)}.find().limit(20)`, `<b class="cut" title="${esc(c.name)}">${esc(plain(c.name))}</b>`, "", `<span class="con-n">${c.type === "view" ? "View" : c.count != null ? num(c.count) : ""}</span>`)).join("")}</div>` : `<p class="con-none">No collections in ${esc(plain(C.db))} yet. The first document that you insert makes one.</p>`,
    typed: () => C.typed.length ? `<div class="con-list">${[...C.typed].reverse().map(t => item(t, `<code>${esc(t.length > 160 ? t.slice(0, 160) + "…" : t)}</code>`)).join("")}</div>` : '<p class="con-none">Lines that you run stand here until you close this page. Those with a password are left out.</p>',
    ready: () => READY().map(([g, ...all]) => `<h3>${g}</h3><div class="con-list">${all.map(([t, about]) => item(t, `<code>${esc(t.replace(/\s*\n\s*/g, " "))}</code>`, about)).join("")}</div>`).join(""),
  }[C.view]();
  return `<div class="con-views">${seg("What to show", "conview", VIEWS, C.view)}</div><div class="con-items">${body}</div>`;
}
const drawPanel = () => { put("con-panel", panel()); if (!side.hidden) put("con-sheet", panel()) };

function page() {
  whose();
  setTimeout(() => { fit(); bottom(); if (matchMedia("(pointer: fine)").matches) $("#con-in")?.focus({ preventScroll: true }) });
  const tap = (text, name = text, by = 0) => `<button type="button" data-act="conkey" data-arg="${esc(text)}" data-by="${by}" aria-label="${esc(name)}">${esc(text)}</button>`;
  return `<div class="con"><div class="con-main"><div class="con-bar"><h1>Console</h1><div class="con-db" id="con-db">${dbPick()}</div><span class="con-who help">${ME.auth ? `Runs as ${esc(plain(ME.user))}` : "No sign-in"}</span>
<span class="con-acts">${signBtn("conclear", "trash", "Clear the page", "", "ghost")}${signBtn("conpanel", "panel", "Collections, history and examples", "", "ghost con-more")}${btn("connew", `${sign("plus")}<span>New session</span>`, "con-new")}</span></div>
<div id="con-said" class="con-said" role="log" aria-label="What was run and what came of it" tabindex="0">${said()}</div>
<div class="con-foot"><div id="con-names" class="con-names" aria-label="Names that fit" role="group"></div><div class="con-type"><div class="con-edit"><pre aria-hidden="true" id="con-paint"></pre><textarea id="con-in" rows="1" aria-label="Command" aria-describedby="con-keys" placeholder="${esc(target())}.find()" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" enterkeyhint="go">${esc(C.draft)}</textarea></div>
<div class="con-under"><p id="con-keys" class="con-keys"><span><kbd>Enter</kbd> Run</span><span><kbd>Shift Enter</kbd> New line</span><span><kbd>Tab</kbd> Complete</span><span><kbd>↑</kbd> Earlier</span></p>
<div class="con-taps" role="group" aria-label="Keys">${btn("contab", "Tab")}${signBtn("conback", "up", "Earlier line", "-1")}${tap(".")}${tap("$")}${tap("{  }", "Braces", 2)}${tap("()", "Parentheses", 1)}${tap('""', "Quotes", 1)}${tap("[]", "Brackets", 1)}</div><span id="con-run">${runButton()}</span></div></div></div></div>
<aside class="con-side" id="con-panel" aria-label="Collections, history and examples">${panel()}</aside></div>`;
}
const bottom = () => { const e = $("#con-said"); if (e) e.scrollTop = C.said.length || C.running ? e.scrollHeight : 0 };
/** The field is as high as its text, and what is under it has the text in colours. */
const fit = () => { const e = $("#con-in"), log = $("#con-said"); if (!e) return; const low = log.scrollTop + log.clientHeight > log.scrollHeight - 8; e.style.height = "auto"; e.style.height = Math.min(e.scrollHeight, 240) + "px"; $("#con-paint").innerHTML = paint(e.value) + "\n"; $("#con-paint").scrollTop = e.scrollTop; if (low) bottom() };
const names = all => { const log = $("#con-said"), low = log && log.scrollTop + log.clientHeight > log.scrollHeight - 8; C.names = all; put("con-names", all.slice(0, 40).map(n => btn("conname", esc(n), "small mono", n)).join("") + (all.length > 40 ? `<span class="help">and ${num(all.length - 40)} more</span>` : "")); if (low) bottom() };
/** Draws what changes, and leaves the field as it is, with its caret. */
function renew() {
  if (where() !== "console" || !$("#con-said")) return;
  put("con-said", said()); put("con-run", runButton()); put("con-db", dbPick()); drawPanel(); bottom();
  $("#con-in").placeholder = C.running ? "Running…" : `${target()}.find()`;
}
const add = s => { C.said.push({ id: String(++C.count), ...s }); while (C.said.length > SAID) C.said.shift() };
const byId = id => C.said.find(s => s.id === id);
const set = text => { C.draft = text; names([]); const e = $("#con-in"); if (!e) return; e.value = text; fit(); e.focus(); e.setSelectionRange(text.length, text.length) };
const typedIn = e => { C.draft = e.value; if (C.names.length) names([]); fit() };
/** The names of databases and collections again, after a line that may have changed them. */
const reread = () => may(formNames()).then(() => { D.stale = true; if (where() === "console" && $("#con-said")) { put("con-db", dbPick()); drawPanel() } }, () => {});

async function run() {
  const code = C.draft.trim(), field = $("#con-in");
  if (!code || C.running) return;
  if (/^(cls|clear)$/.test(code)) { C.said = []; set(""); return renew() }
  const stop = C.running = new AbortController(), item = { db: C.db, line: code, out: "" }, began = performance.now();
  stop.item = { ...item, going: true }; names([]);
  renew();
  const clock = setInterval(() => { const e = $("#con-time"); if (e && stop === C.running) e.textContent = `Running, ${num((performance.now() - began) / 1000)} s` }, 1000);
  try {
    const r = await send({ code }, stop.signal);
    if (stop !== C.running) return;
    if (r.more) { set(`${C.draft}\n`); return }
    if (r.fresh && C.used) add({ out: "The session before had been closed, so its variables are gone.", note: true });
    Object.assign(item, { out: r.out, failed: r.failed, ms: performance.now() - began });
    if (r.clear) C.said = [];
    if (!r.clear || r.out) add(item);
    C.db = r.db || C.db; C.used = true;
    if (r.closed) { newSession(); add({ out: "The variables took too much memory, so a new session starts.", note: true }) }
  } catch (e) {
    if (stop !== C.running) return;
    add({ ...item, ms: performance.now() - began, out: e.name === "AbortError" ? "Stopped. A write that had begun may still be done." : e.message, failed: true });
  } finally {
    clearInterval(clock);
    if (stop === C.running) { C.running = null; renew() }
  }
  if (!SECRET.test(code) && C.typed.at(-1) !== code) C.typed = [...C.typed, code].slice(-TYPED);
  C.at = C.typed.length;
  if (C.draft.trim() === code) set(""); else field?.focus();
  // what was run may have made or dropped databases and collections
  D.stale = true;
  drawPanel();
  if (/insert|drop|create|rename|save|update|replace|delete|remove|bulk|\$out|\$merge|^use\b/i.test(code)) reread();
}
/** The end of the word before the caret, as far as all that fit agree. */
async function complete(field) {
  const from = field.selectionStart, whole = field.value, before = whole.slice(0, from), line = before.slice(before.lastIndexOf("\n") + 1);
  if (C.running) return;
  const r = await send({ code: line, complete: true });
  if (!r.names?.length || field.value !== whole || field.selectionStart !== from) return;
  let all = r.names[0];
  for (const n of r.names) while (!n.startsWith(all)) all = all.slice(0, -1);
  const more = all.slice(r.start.length);
  if (more) { field.setRangeText(more, from, field.selectionEnd, "end"); C.draft = field.value; fit() }
  C.start = r.start + more;
  names(r.names.length > 1 ? r.names : []);
}
function back(by) {
  if (C.at === C.typed.length) C.unsent = C.draft;
  const to = Math.max(0, Math.min(C.typed.length, C.at + by));
  if (to === C.at) return;
  C.at = to; set(C.typed[to] ?? C.unsent ?? "");
}
document.addEventListener("keydown", e => {
  const f = e.target;
  if (f.id !== "con-in" || e.isComposing) return;
  if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); C.draft = f.value; run() }
  else if (e.key === "Tab" && !e.shiftKey && /[^\s]$/.test(f.value.slice(0, f.selectionStart))) { e.preventDefault(); complete(f).catch(x => say(x.message)) }
  else if (e.key === "ArrowUp" && !f.value.slice(0, f.selectionStart).includes("\n") && C.typed.length) { e.preventDefault(); back(-1) }
  else if (e.key === "ArrowDown" && !f.value.slice(f.selectionEnd).includes("\n") && C.at < C.typed.length) { e.preventDefault(); back(1) }
  else if (e.key.toLowerCase() === "l" && e.ctrlKey) { e.preventDefault(); C.said = []; renew() }
});
document.addEventListener("input", e => { if (e.target.id === "con-in") typedIn(e.target) });
document.addEventListener("scroll", e => { if (e.target.id === "con-in") $("#con-paint").scrollTop = e.target.scrollTop }, true);

// (a tap on one of these leaves the keyboard of a phone where it is)
document.addEventListener("pointerdown", e => { if (e.target.closest?.(".con-taps,.con-names")) e.preventDefault() });
document.addEventListener("mousedown", e => { if (e.target.closest?.(".con-taps,.con-names")) e.preventDefault() });

V.console = { load: async () => { await may(formNames()); whose() }, html: page, cls: "full" };
Object.assign(ACT, {
  conrun: () => run(),
  constop: () => C.running?.abort(),
  conclear: () => { C.said = []; renew(); $("#con-in")?.focus() },
  conexample: a => { set(a); return run() },
  /** Into the field, to be changed there or run. */
  conput: a => { if (!side.hidden) closeSide(); set(a) },
  conagain: id => { const s = byId(id); if (s) set(s.line) },
  concopy: id => { const s = byId(id); return s && ACT.copy(s.out) },
  conopen: id => { const s = byId(id), e = $("#con-said"); if (!s) return; s.open = !s.open; const y = e.scrollTop; put("con-said", said()); e.scrollTop = y },
  conview: a => { C.view = a; drawPanel() },
  conpanel: (_, b) => { openSide("Console", `<div id="con-sheet" class="con-sheet">${panel()}</div>`, b, { cls: "con-over" }) },
  conuse: a => { if (a === C.db || C.running) return; const draft = C.draft; C.draft = `use ${a}`; return run().then(() => { if (draft) set(draft) }) },
  contab: () => complete($("#con-in")),
  conback: by => back(+by),
  conname: n => { const e = $("#con-in"), at = e.selectionStart; if (n.startsWith(C.start || "")) e.setRangeText(n.slice((C.start || "").length), at, e.selectionEnd, "end"); typedIn(e); e.focus() },
  conkey: (t, b) => { const e = $("#con-in"); e.setRangeText(t, e.selectionStart, e.selectionEnd, "end"); const to = e.selectionStart - +b.dataset.by; e.setSelectionRange(to, to); typedIn(e); e.focus() },
  connew: () => {
    C.running?.abort(); C.running = null;
    send({ close: true }).catch(() => {});
    newSession(); C.db = firstDb();
    add({ out: "A new session. Variables of the one before are gone.", note: true });
    renew(); $("#con-in")?.focus();
  },
});
})();

"use strict";
// The page Console: a shell like mongosh in the browser. A line goes to the server, which runs it with the rights of who has signed in,
// see src/terminal/shell/console.rs. Variables, `use` and `it` last until the session is closed.
(() => {
const EXAMPLES = ["show dbs", "show collections", "db.stats()", "help"];
/** What is kept of what was said, and of the lines that were typed. */
const SAID = 200, TYPED = 100;
/** Lines that may hold a password are not kept, to be brought back by a later key. */
const SECRET = /pwd|password|createUser|updateUser|\.auth\b/i;
const C = { id: "", owner: "", db: "", said: [], typed: [], at: 0, draft: "", running: null, used: false };
const newSession = () => { C.id = hex(crypto.getRandomValues(new Uint8Array(12))); C.used = false };
/** Another person at this tab gets nothing of what the one before has seen or typed. */
function whose() {
  const who = ME.user ? `${ME.user}@${ME.db}` : "";
  if (C.id && C.owner === who) return;
  C.running?.abort();
  Object.assign(C, { owner: who, db: S.db || "test", said: [], typed: [], at: 0, draft: "", running: null });
  newSession();
}
async function send(doc, signal) {
  let r, body;
  try {
    r = await fetch("/api/console", { method: "POST", headers: { "Content-Type": "application/bson" }, body: encode({ id: C.id, db: C.db, ...doc }), signal });
    body = new Uint8Array(await r.arrayBuffer());
  } catch (e) { if (e.name === "AbortError") throw e; throw new Refused("Can't reach the server. Check that it is running.", "gone") }
  if (r.ok) return answered(decode(body));
  if (r.status === 401 && ME.user) { ME = await api("state"); draw() }
  throw new Refused(new TextDecoder().decode(body), r.status);
}

// ---- what it looks like ----
const prompt = () => `${esc(C.db)}&gt;`;
const output = s => s.note ? `<p class="con-note">${esc(s.out)}</p>` : s.failed ? alert(`<pre>${esc(s.out)}</pre>`) : s.out ? `<pre class="con-out">${s.out.length < 60000 ? paint(s.out) : esc(s.out)}</pre>` : "";
const entry = s => `<div class="con-entry">${s.line === undefined ? "" : `<div class="con-line"><b>${esc(s.db)}&gt;</b><pre>${esc(s.line)}</pre></div>`}${output(s)}</div>`;
const nothing = () => `<div class="con-nothing"><p>Type a command as in mongosh, such as <code>db.birds.find()</code>. It runs with your user's rights.</p><div class="row">${EXAMPLES.map(e => btn("conexample", esc(e), "small mono", e)).join("")}</div></div>`;
const said = () => C.said.length ? C.said.map(entry).join("") : nothing();
const runButton = () => C.running ? btn("constop", `${sign("close")}Stop`) : btn("conrun", `${sign("play")}Run`, "main");
function page() {
  whose();
  setTimeout(() => { fit(); bottom(); if (matchMedia("(pointer: fine)").matches) $("#con-in")?.focus({ preventScroll: true }) });
  return head("Console", "A shell like mongosh. Commands run with your user's rights, each line for up to 60 seconds.", btn("connew", "New session") + btn("conclear", "Clear"))
    + `<section class="con"><div id="con-said" class="con-said" role="log" aria-label="What was run and what came of it" tabindex="0">${said()}</div>
<div class="con-type"><label for="con-in" id="con-db">${prompt()}</label><textarea id="con-in" rows="1" aria-label="Command" placeholder="${C.running ? "Running…" : "db.collection.find()"}" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false">${esc(C.draft)}</textarea><span id="con-run">${runButton()}</span></div>
<p class="help con-keys">Enter runs, Shift Enter starts a new line, Tab completes, the arrows bring back earlier lines.</p></section>`;
}
const bottom = () => { const e = $("#con-said"); if (e) e.scrollTop = e.scrollHeight };
const fit = () => { const e = $("#con-in"); if (!e) return; e.style.height = "auto"; e.style.height = Math.min(e.scrollHeight + 2, 240) + "px" };
/** Draws what changes, and leaves the field as it is, with its caret. */
function renew() {
  if (where() !== "console" || !$("#con-said")) return;
  put("con-said", said()); put("con-run", runButton()); put("con-db", prompt()); bottom();
  $("#con-in").placeholder = C.running ? "Running…" : "db.collection.find()";
}
const add = s => { C.said.push(s); while (C.said.length > SAID) C.said.shift() };
const set = text => { C.draft = text; const e = $("#con-in"); if (!e) return; e.value = text; fit(); e.focus(); e.setSelectionRange(text.length, text.length) };

async function run() {
  const code = C.draft.trim(), field = $("#con-in");
  if (!code || C.running) return;
  if (/^(cls|clear)$/.test(code)) { C.said = []; set(""); return renew() }
  const stop = C.running = new AbortController(), item = { db: C.db, line: code, out: "" };
  renew();
  try {
    const r = await send({ code }, stop.signal);
    if (stop !== C.running) return;
    if (r.more) { set(`${C.draft}\n`); return }
    if (r.fresh && C.used) add({ out: "The session before had been closed, so its variables are gone.", note: true });
    Object.assign(item, { out: r.out, failed: r.failed });
    if (r.clear) C.said = [];
    if (!r.clear || r.out) add(r.clear ? { out: r.out } : item);
    C.db = r.db || C.db; C.used = true;
    if (r.closed) { newSession(); add({ out: "The variables took too much memory, so a new session starts.", note: true }) }
  } catch (e) {
    if (stop !== C.running) return;
    add({ ...item, out: e.name === "AbortError" ? "Stopped. A write that had begun may still be done." : e.message, failed: true });
  } finally {
    if (stop === C.running) { C.running = null; renew() }
  }
  if (!SECRET.test(code) && C.typed.at(-1) !== code) C.typed = [...C.typed, code].slice(-TYPED);
  C.at = C.typed.length;
  if (C.draft.trim() === code) set(""); else field?.focus();
  // what was run may have made or dropped databases and collections
  D.stale = true;
}
/** The end of the word before the caret, as far as all that fit agree. */
async function complete(field) {
  const from = field.selectionStart, before = field.value.slice(0, from), line = before.slice(before.lastIndexOf("\n") + 1);
  if (C.running) return;
  const r = await send({ code: line, complete: true });
  if (!r.names?.length || field.value.slice(0, from) !== before) return;
  let all = r.names[0];
  for (const n of r.names) while (!n.startsWith(all)) all = all.slice(0, -1);
  const more = all.slice(r.start.length);
  if (more) { field.setRangeText(more, from, field.selectionEnd, "end"); C.draft = field.value; fit() }
  else if (r.names.length > 1) { add({ out: r.names.join("   "), note: true }); renew() }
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
document.addEventListener("input", e => { if (e.target.id === "con-in") { C.draft = e.target.value; fit() } });

V.console = { load: async () => whose(), html: page };
Object.assign(ACT, {
  conrun: () => run(),
  constop: () => C.running?.abort(),
  conclear: () => { C.said = []; renew(); $("#con-in")?.focus() },
  conexample: a => { set(a); return run() },
  connew: () => {
    C.running?.abort(); C.running = null;
    send({ close: true }).catch(() => {});
    newSession(); C.db = S.db || "test";
    add({ out: "A new session. Variables of the one before are gone.", note: true });
    renew(); $("#con-in")?.focus();
  },
});
})();

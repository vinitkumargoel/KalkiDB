"use strict";
// Who may come in and how it is set up: sign-in, Users, Agents, API keys, Connections, Replication and Server.

// ---- agents ----
const askAgents = (what, more = {}) => own("agents", { do: what, ...more });
async function loadAgents() {
  if (!ME.auth) return;
  const [r, log] = await Promise.all([askAgents("list"), askAgents("log"), pollWrites()]), last = new Map(log.last.map(l => [l._id, l]));
  D.agents = r.agents.map(a => ({ ...a, last: last.get(a.id)?.last, calls: last.get(a.id)?.calls || 0 }));
  D.done = log.log;
}
/** What agents did meanwhile, counted for each. */
async function pollDone() {
  const { log } = await askAgents("log", { recent: true }), seen = +(D.done[0]?.ts || 0);
  for (const e of log) { const a = +e.ts > seen && D.agents.find(a => a.id === e.agent); if (a) { a.calls++; if (!(a.last > e.ts)) a.last = e.ts } }
  D.done = log;
}
/** What agents have changed, and what waits for a person. */
async function pollWrites() {
  const [all, waits] = await Promise.all([askAgents("writes", { most: S.trail }), askAgents("writes", { state: "waiting", most: 1000 })]);
  D.writes = all.writes; D.days = Number(all.days); D.waits4me = waits.writes;
}
/** The same for the other pages, which only show how many wait. Who may not see agents doesn't hear of it. */
const pollWaiting = async () => { const r = ME.auth ? await may(askAgents("writes", { state: "waiting", most: 1000 })) : null; D.waits4me = r?.writes || [] };
/** Where agents or programs connect to. A server that listens everywhere is reached by the name that this page has. */
const urlOf = (at = "::1", port, path) => { const host = /^(127\.|::1$)/.test(at) ? "localhost" : /^(0\.0\.0\.0|::)$/.test(at) ? location.hostname : at.includes(":") ? `[${at}]` : at; return `http${ME.tls ? "s" : ""}://${host}:${port}${path}` };
const agentsUrl = () => urlOf(ME.agentsAt, ME.agentsPort || ME.port + 2000, "/mcp");
const placeText = a => (a.coll == null ? `All of ${a.db}` : `${a.db}.${a.coll}`) + (a.hide.length ? ` without ${a.hide.join(", ")}` : "");
const agentState = a => a.stopped ? state("warn", "Stopped") : a.expires && a.expires <= Date.now() ? state("warn", "Expired") : ME.agentsPort ? state("ok", "Active") : '<span class="help">Can\'t connect</span>';
const ACTS = [["insert", "Add documents"], ["update", "Change documents"], ["delete", "Delete documents"], ["create", "Create collections and indexes"], ["drop", "Drop collections and indexes"]];
const MODES = { off: "No", ask: "After approval", allow: "Yes" };
const modes = a => ACTS.map(([k]) => a.may?.[k] || "off"), writesOf = a => a.access.flatMap(modes);
/** What an agent may change in one place, in words. */
const mayText = x => { const m = modes(x), of = k => ACTS.filter((_, i) => m[i] === k).map(([, t]) => t.toLowerCase()).join(", "); return [of("allow") && `May ${of("allow")}`, of("ask") && `asks before it may ${of("ask")}`].filter(Boolean).join("; ").replace(/^a/, "A") || "Reads only" };
const powers = a => [a.access.length ? "Read data" : "", writesOf(a).includes("allow") ? "Change data" : writesOf(a).includes("ask") && "Change data after approval", a.perf && (a.values ? "Performance, with values" : "Performance"), a.log && "Server log"].filter(Boolean).join(", ") || "Nothing";
const OUTCOME = { ok: () => state("ok", "Done"), asked: () => state("info", "Asked"), refused: e => `<span title="${esc(e.why || "")}">${state("warn", "Refused")}</span>`, failed: e => `<span title="${esc(e.why || "")}">${state("bad", "Failed")}</span>` };
const doneRow = e => { const place = esc(e.coll ? `${e.db}.${e.coll}` : ""), out = (OUTCOME[e.outcome] || OUTCOME.failed)(e), took = e.ms == null ? "" : `${num(e.ms)} ms`, docs = e.docs == null ? "" : num(e.docs); return [e, place, out, took, docs] };
const doneTable = all => `<div class="log">${table(["When", "Agent", "Tool", "Collection", ">Took", ">Documents", "Outcome"], (all || []).map(doneRow).map(([e, place, out, took, docs]) => `<tr><td class="nowrap">${since(e.ts)}</td><td>${esc(e.label)}</td><td>${esc(e.tool || "Sign-in")}</td><td class="cut" title="${esc(e.query || "")}">${place}</td><td class="n">${took}</td><td class="n">${docs}</td><td>${out}</td></tr>`), "No agent has done anything yet.")}</div>`;
/** The same for one agent, in the narrow panel, with what it asked and why it was refused. */
const doneList = all => all.length ? all.slice(0, 50).map(doneRow).map(([e, place, out, took, docs]) => `<div class="did"><div class="row"><b>${esc(e.tool || "Sign-in")}</b><span>${place}</span>${out}</div><p class="help">${[since(e.ts), took, docs && many(e.docs, "document"), esc(e.client || "")].filter(Boolean).join(" · ")}</p>${e.query ? `<code>${esc(e.query)}</code>` : ""}${e.why ? `<p>${esc(e.why)}</p>` : ""}</div>`).join("") : '<p class="help">Nothing yet.</p>';
// ---- what agents change ----
const WRITE = { insert: "Add documents", update: "Change documents", delete: "Delete documents", "create collection": "Create collection", "create index": "Create index", "drop collection": "Drop collection", "drop index": "Drop index",
  made: "Agent created", changed: "Settings changed", "new key": "New key", stopped: "Agent stopped", started: "Agent started", deleted: "Agent deleted" };
const WSTATE = { waiting: ["info", "Waiting"], running: ["info", "Running"], done: ["ok", "Done"], failed: ["bad", "Failed"], refused: ["warn", "Refused"], expired: ["warn", "Nobody decided"], interrupted: ["bad", "Interrupted"] };
const wstate = w => state(...(WSTATE[w.state] || ["bad", esc(w.state)]));
/** Characters that nobody can see, or that turn the text around, are shown as their numbers: what is approved has to be what it looks like. */
const plain = s => s.replace(/[\u00ad\u034f\u061c\u115f\u1160\u17b4\u17b5\u180b-\u180f\u200b-\u200f\u2028-\u202e\u2060-\u206f\u3164\ufe00-\ufe0f\ufeff\uffa0\ufff0-\ufffb]|[\u{e0000}-\u{e0fff}]/gu, c => `\\u{${c.codePointAt(0).toString(16)}}`);
/** JSON with line breaks. It works on the text, so that no number or repeated field gets lost. */
function pretty(json) {
  let o = "", deep = 0;
  const line = () => "\n" + "  ".repeat(deep);
  for (const [t] of json.matchAll(/"(?:[^"\\]|\\.)*"|[{}[\],:]|[^\s"{}[\],:]+/g)) o += t === "{" || t === "[" ? (deep++, t + line()) : t === "}" || t === "]" ? (deep--, line() + t) : t === "," ? t + line() : t === ":" ? ": " : t;
  return plain(o.replace(/([{[])\s+([}\]])/g, "$1$2"));
}
/** The fields of an object in JSON, each with its text. Null: it is something else, or one is there twice. */
function parts(json) {
  if (json?.[0] !== "{") return null;
  const all = new Map();
  let deep = 0, key = null, text = "";
  for (const [t] of json.matchAll(/"(?:[^"\\]|\\.)*"|[{}[\],:]|[^\s"{}[\],:]+/g)) {
    if (deep === 1 && t === ":" && key === null) { key = text; text = ""; continue }
    if (deep === 1 && (t === "," || t === "}")) { if (key !== null) { if (all.has(key)) return null; all.set(key, text) } key = null; text = ""; if (t === "}") deep--; continue }
    if (t === "}" || t === "]") deep--;
    if (deep++ || t !== "{") text += t;
    if (t !== "{" && t !== "[") deep--;
  }
  return all;
}
/** What differs between two objects: the path, and its text before and after. */
function differ(a, b, at = "") {
  const x = parts(a), y = parts(b);
  if (!x || !y || at && Object.keys(JSON.parse(a)).concat(Object.keys(JSON.parse(b))).some(k => k[0] === "$")) return [[at, a, b]];
  return [...new Set([...x.keys(), ...y.keys()])].filter(k => x.get(k) !== y.get(k)).flatMap(k => { const p = (at && at + ".") + JSON.parse(k); return x.has(k) && y.has(k) ? differ(x.get(k), y.get(k), p) : [[p, x.get(k), y.get(k)]] });
}
const lineOf = (k, sign, t) => `<div class="${k}"><b>${sign}</b><code>${esc(pretty(t))}</code></div>`;
/** One changed document: all of it if it came or went, or else the fields that differ. */
const change = c => {
  const [a, b] = [c.before, c.after], id = parts(b || a)?.get('"_id"') || "";
  const rows = a && b ? differ(a, b).map(([p, x, y]) => `<div class="path">${esc(plain(p))}</div>${x == null ? "" : lineOf("was", "−", x)}${y == null ? "" : lineOf("is", "+", y)}`).join("") : a ? lineOf("was", "−", a) : b ? lineOf("is", "+", b) : "";
  return `<div class="diff"><div class="row"><b>_id</b> <code>${esc(plain(id))}</code></div>${rows}</div>`;
};
const placeOf = w => w.db ? `${w.db}.${w.coll}` : "";
const waitList = () => (D.waits4me || []).length ? `<section class="waits"><h2>Waiting for you</h2>${table(["Agent", "Wants to", "Collection", ">Documents", "Asked", ""], D.waits4me.map(w => `<tr data-act="write" data-arg="${esc(w._id)}" tabindex="0"><td><b>${esc(plain(w.label))}</b></td><td>${WRITE[w.act] || esc(w.act)}</td><td class="cut" title="${esc(placeOf(w))}">${esc(plain(placeOf(w)))}</td><td class="n">${/collection|index/.test(w.act) && !Number(w.count) ? "" : num(w.count)}</td><td class="nowrap">${since(w.at)}</td><td class="n">${btn("write", "Review", "small", w._id)}</td></tr>`))}</section>` : "";
const writeTable = () => `${table(["When", "Agent", "What", "Collection", ">Documents", "Decided by", "State"], (D.writes || []).filter(w => w.state !== "waiting").map(w => `<tr data-act="write" data-arg="${esc(w._id)}" tabindex="0"><td class="nowrap">${since(w.at)}</td><td>${esc(plain(w.label))}</td><td>${WRITE[w.act] || esc(w.act)}</td><td class="cut" title="${esc(placeOf(w))}">${esc(plain(placeOf(w)))}</td><td class="n">${w.done == null || w.kind == null ? "" : num(w.done)}</td><td>${w.by ? esc(w.by) : w.approval === false ? '<span class="help">Allowed</span>' : ""}</td><td>${wstate(w)}</td></tr>`), "No agent has changed anything yet.")}${(D.writes || []).length >= S.trail && S.trail < 1000 ? `<div>${btn("oldwrites", "Show older")}</div>` : ""}`;
/** The documents of a change, some at a time. */
const changesOf = (id, r, from) => r.changes.map(change).join("") + (r.more ? `<div>${btn("morechanges", "Show more", "small", `${id} ${from + r.changes.length}`)}</div>` : "");
const agentTable = () => table(["Agent", "Permissions", "Collections", ">Calls", "Last call", "Expires", "State"], (D.agents || []).map((a, i) => `<tr data-act="agent" data-arg="${i}" tabindex="0"><td><b>${esc(a.label)}</b></td><td>${powers(a)}</td><td class="cut" title="${esc(a.access.map(placeText).join("\n"))}">${a.access.length ? esc(a.access.length > 2 ? many(a.access.length, "entry") : a.access.map(placeText).join("; ")) : ""}</td><td class="n">${num(a.calls)}</td><td>${a.last ? since(a.last) : "Never"}</td><td>${a.expires ? day(a.expires) : "Never"}</td><td>${agentState(a)}</td></tr>`), "There are no agents yet.");
function agents() {
  const top = "AI agents such as Claude Code, Codex and Cursor can use this database. Each has a key, and may do only what you allow here.";
  if (!ME.auth) return head("Agents", top) + alert("<b>This server doesn't ask for a sign-in,</b> so agents can't be told apart from anyone else. Start it with --auth, and with --mcp to let agents in.", "warn") + copy(`kalkidb --auth --mcp ${ME.port + 2000} …`);
  return head("Agents", top, ((D.agents || []).some(a => !a.stopped) ? btn("stopagents", "Stop all") : "") + btn("newagent", "New agent", "main"))
    + (ME.agentsPort ? "" : alert("<b>No agent can connect yet.</b> Restart the server with one more option. Agents on this machine then connect to the port that it names.", "warn") + copy(`--mcp ${ME.port + 2000}`))
    + `<div id="waits">${waitList()}</div>`
    + `<div id="agents">${agentTable()}</div>`
    + `<section><h2>What agents changed</h2><p class="help">Every change stays here${D.days ? ` for ${many(D.days, "day")}` : ""}, with each document before and after it. No user of this database can edit this list, administrators included.</p><div id="writes">${writeTable()}</div></section>`
    + `<section><h2>Calls</h2><div id="done">${doneTable(D.done)}</div></section>`;
}
const placeRow = (a = {}) => {
  const now = a.db ? `${a.db}.${a.coll ?? ""}` : "", dbs = D.dbs.filter(d => !HIDDEN.has(d)), known = dbs.flatMap(d => [`${d}.`, ...(D.colls[d] || []).filter(c => c.name !== "system.profile").map(c => `${d}.${c.name}`)]);
  const mode = modes(a), kind = mode.every(m => m === "off") ? "off" : mode.every(m => m === "ask") ? "ask" : "own";
  const one = p => `<option value="${esc(p)}" ${p === now ? "selected" : ""}>${p.endsWith(".") ? `All of ${esc(p.slice(0, -1))}` : esc(p)}</option>`;
  return `<div class="place"><label>Collection<select name="place"><option value="">Choose</option>${(now && !known.includes(now) ? [now, ...known] : known).map(one).join("")}</select></label><label>Hidden fields<input name="hide" value="${esc((a.hide || []).join(", "))}" placeholder="email, card.number" spellcheck="false" autocomplete="off"></label><label>Changes<select name="write" data-write><option value="off" ${kind === "off" ? "selected" : ""}>Read only</option><option value="ask" ${kind === "ask" ? "selected" : ""}>Ask me before every change</option><option value="own" ${kind === "own" ? "selected" : ""}>Choose for each kind</option></select></label>${btn("dropplace", "Remove", "small")}
<div class="acts" ${kind === "own" ? "" : "hidden"}>${ACTS.map(([k, t], i) => `<label>${t}<select name="may-${k}">${Object.entries(MODES).filter(([m]) => k !== "drop" || m !== "allow").map(([m, w]) => `<option value="${m}" ${mode[i] === m ? "selected" : ""}>${w}</option>`).join("")}</select></label>`).join("")}</div></div>`;
};
const LIMITS = [["seconds", "Seconds for a call", 10], ["docs", "Documents in an answer", 100], ["kb", "Kilobytes in an answer", 256], ["minute", "Calls in a minute", 60], ["once", "Calls at a time", 2], ["writes", "Documents changed by a call", 100]];
const tick = (name, on, text, help) => `<label class="check"><input type="checkbox" name="${name}" ${on ? "checked" : ""}><span>${text}<span class="help">${help}</span></span></label>`;
const agentForm = a => `<label>Name<input name="label" value="${esc(a.label || "")}" maxlength="80" placeholder="Claude Code of the shop team" autocomplete="off" required></label>
<div class="places"><h3>Permissions</h3>${(a.access || [{}]).map(placeRow).join("")}<div>${btn("addplace", "Add another", "small")}</div></div>
<div class="places"><h3>May also see</h3>${tick("perf", a.perf, "How the server performs", "Slow queries, running operations, missing indexes, load. Names of all collections and fields can stand in them.")}${tick("values", a.values, "Values in slow queries", "Without this, an agent sees &lt;string&gt; in place of what people searched for. With it, also values of hidden fields.")}${tick("log", a.log, "The server's log", "Its lines can hold user names, addresses and parts of documents.")}</div>
<label>Expires on<input type="date" name="expires" value="${a.expires ? a.expires.toISOString().slice(0, 10) : ""}"><span class="help">Leave it empty for a key that never expires.</span></label>
<details><summary>Limits</summary><div class="fields">${LIMITS.map(([k, t, n]) => `<label>${t}<input name="${k}" inputmode="numeric" value="${a.limits ? num(a.limits[k]).replaceAll(",", "") : n}" autocomplete="off" required></label>`).join("")}${tick("scans", a.scans, "May read large collections from end to end", "Otherwise a search in more than 100,000 documents needs an index.")}<label>Only from these addresses<input name="from" value="${esc((a.from || []).join(", "))}" placeholder="10.1.2.0/24, 192.168.1.7" autocomplete="off"><span class="help">Leave it empty for any address.</span></label></div></details>`;
const words = s => s.split(",").map(x => x.trim()).filter(Boolean);
function agentFrom(f) {
  const hide = f.getAll("hide"), write = f.getAll("write"), each = ACTS.map(([k]) => f.getAll(`may-${k}`));
  const access = f.getAll("place").map((p, i) => { const [db, coll] = refs(p); return { db, ...coll && { coll }, hide: words(hide[i]), may: Object.fromEntries(ACTS.map(([k], n) => [k, write[i] === "own" ? each[n][i] : write[i]])) } }).filter(a => a.db), limits = {};
  for (const [k, t] of LIMITS) { if (!/^\d{1,5}$/.test(f.get(k).trim())) throw Error(`${t}: give a whole number.`); limits[k] = +f.get(k) }
  const o = { label: f.get("label"), access, limits, from: words(f.get("from")) };
  for (const k of ["perf", "values", "log", "scans"]) o[k] = !!f.get(k);
  if (o.values && !o.perf) throw Error("Values in slow queries need \"How the server performs\" too.");
  if (!access.length && !o.perf && !o.log) throw Error("Choose a collection, or something else that this agent may see.");
  if (f.get("expires")) { o.expires = new Date(f.get("expires") + "T23:59:59Z"); if (o.expires <= Date.now()) throw Error("The key has to end on a later day.") }
  return o;
}
function showKey(title, key) {
  const url = agentsUrl(), auth = `Authorization: Bearer ${key}`, part = (t, help, text) => `<section><h3>${t}</h3>${help ? `<p class="help">${help}</p>` : ""}${copy(text)}</section>`;
  ask(title, `${alert("<b>Copy the key now.</b> The server keeps no copy that anyone could read.", "warn")}${copy(key)}
${part("Claude Code", "Run this in a terminal:", `claude mcp add --transport http kalkidb ${url} --header "${auth}"`)}
${part("Codex", "Add this to ~/.codex/config.toml:", `[mcp_servers.kalkidb]\nurl = "${url}"\nhttp_headers = { "Authorization" = "Bearer ${key}" }`)}
${part("Cursor and others", "Add this to .cursor/mcp.json, or where the program keeps its MCP servers:", JSON.stringify({ mcpServers: { kalkidb: { url, headers: { Authorization: `Bearer ${key}` } } } }, null, 2))}`, "I have the key", () => {});
  $(".end [data-act=cancel]", dlg).remove();
}

// ---- API keys ----
const askKeys = (what, more = {}) => own("keys", { do: what, ...more });
async function loadKeys() { if (ME.auth) D.keys = (await askKeys("list")).keys }
const KEY_MAY = { read: "Read", write: "Read and write", manage: "Read, write, and manage collections" };
const KEY_LIMITS = [["seconds", "Seconds for a command", 30], ["minute", "Commands in a minute", 6000], ["once", "Commands at a time", 32]];
const keyPlace = a => a.coll == null ? `All of ${a.db}` : `${a.db}.${a.coll}`;
const keyState = k => k.stopped ? state("warn", "Stopped") : k.expires && k.expires <= Date.now() ? state("warn", "Expired") : ME.httpPort ? state("ok", "Active") : '<span class="help">Can\'t connect</span>';
const keyTable = () => table(["Key", "Permissions", "Collections", ">Commands", "Last used", "Expires", "State"], (D.keys || []).map((k, i) => `<tr data-act="apikey" data-arg="${i}" tabindex="0"><td><b>${esc(k.label)}</b></td><td>${[...new Set(k.access.map(a => KEY_MAY[a.level]))].join("; ")}</td><td class="cut" title="${esc(k.access.map(keyPlace).join("\n"))}">${esc(k.access.length > 2 ? many(k.access.length, "entry") : k.access.map(keyPlace).join("; "))}</td><td class="n">${num(k.calls)}</td><td>${k.last ? since(k.last) : "Not since the start"}</td><td>${k.expires ? day(k.expires) : "Never"}</td><td>${keyState(k)}</td></tr>`), "There are no keys yet.");
function apiKeys() {
  const top = "With a key, a program uses this database over HTTP, for example a Cloudflare Worker. It may do only what you allow here.";
  if (!ME.auth) return head("API keys", top) + alert("<b>This server doesn't ask for a sign-in,</b> so it can't take keys. Start it with --auth and --http.", "warn") + copy(`kalkidb --auth --http ${ME.port + 3000} …`);
  return head("API keys", top, btn("newkey", "New key", "main"))
    + (ME.httpPort ? "" : alert("<b>No program can connect yet.</b> Restart the server with one more option. Programs on this machine then connect to the port that it names.", "warn") + copy(`--http ${ME.port + 3000}`))
    + `<div id="keys">${keyTable()}</div>`;
}
const keyRow = (a = {}) => {
  const now = a.db ? `${a.db}.${a.coll ?? ""}` : "", known = D.dbs.filter(d => !HIDDEN.has(d)).flatMap(d => [`${d}.`, ...(D.colls[d] || []).filter(c => !c.name.startsWith("system.")).map(c => `${d}.${c.name}`)]);
  return `<div class="place keyplace"><label>Database or collection<select name="place"><option value="">Choose</option>${(now && !known.includes(now) ? [now, ...known] : known).map(p => `<option value="${esc(p)}" ${p === now ? "selected" : ""}>${p.endsWith(".") ? `All of ${esc(p.slice(0, -1))}` : esc(p)}</option>`).join("")}</select></label><label>Access<select name="level">${Object.entries(KEY_MAY).map(([k, t]) => `<option value="${k}" ${a.level === k ? "selected" : ""}>${t}</option>`).join("")}</select></label>${btn("dropplace", "Remove", "small")}</div>`;
};
const keyForm = k => `<label>Name<input name="label" value="${esc(k.label || "")}" maxlength="80" placeholder="Worker of the shop" autocomplete="off" required></label>
<div class="places"><h3>Permissions</h3>${(k.access || [{}]).map(keyRow).join("")}<div>${btn("addkeyplace", "Add another", "small")}</div></div>
<label>Or a database that isn't there yet<input name="newdb" autocomplete="off" spellcheck="false" placeholder="shop"><span class="help">The key may do in it what is chosen in the first line above.</span></label>
<label>Expires on<input type="date" name="expires" value="${k.expires ? k.expires.toISOString().slice(0, 10) : ""}"><span class="help">Leave it empty for a key that never expires.</span></label>
<details><summary>Limits</summary><div class="fields">${KEY_LIMITS.map(([n, t, d]) => `<label>${t}<input name="${n}" inputmode="numeric" value="${k.limits ? num(k.limits[n]).replaceAll(",", "") : d}" autocomplete="off" required></label>`).join("")}<label>Only from these addresses<input name="from" value="${esc((k.from || []).join(", "))}" placeholder="10.1.2.0/24, 192.168.1.7" autocomplete="off"><span class="help">Leave it empty for any address. Behind a tunnel or another web server, this needs --httpProxy.</span></label></div></details>`;
function keyFrom(f) {
  const levels = f.getAll("level"), access = f.getAll("place").map((p, i) => { const [db, coll] = refs(p); return { db, ...coll && { coll }, level: levels[i] } }).filter(a => a.db), limits = {};
  if (f.get("newdb").trim()) access.push({ db: f.get("newdb").trim(), level: levels[0] || "read" });
  if (!access.length) throw Error("Choose a database or a collection.");
  for (const [k, t] of KEY_LIMITS) { if (!/^\d{1,7}$/.test(f.get(k).trim())) throw Error(`${t}: give a whole number.`); limits[k] = +f.get(k) }
  const o = { label: f.get("label"), access, limits, from: words(f.get("from")) };
  if (f.get("expires")) { o.expires = new Date(f.get("expires") + "T23:59:59Z"); if (o.expires <= Date.now()) throw Error("The key has to end on a later day.") }
  return o;
}
/** The only time that the key can be seen, with a first command to try. */
function showApiKey(title, key, access) {
  const { db, coll = "test" } = access[0], url = urlOf(ME.httpAt, ME.httpPort || ME.port + 3000, "/v1/command");
  ask(title, `${alert("<b>Copy the key now.</b> The server keeps no copy that anyone could read.", "warn")}${copy(key)}
<section><h3>Try it</h3><p class="help">Run this in a terminal on the server's machine:</p>${copy(`curl ${url} -H "Authorization: Bearer ${key}" -H "Content-Type: application/json" -d '${JSON.stringify({ find: coll, limit: 1, $db: db }).replaceAll("'", "'\\''")}'`)}</section>
<section><h3>In a Cloudflare Worker</h3><p class="help">Keep the key as a secret, never in the code:</p>${copy("npx wrangler secret put KALKIDB_KEY")}</section>`, "I have the key", () => {});
  $(".end [data-act=cancel]", dlg).remove();
}

// ---- the door ----
const here = () => /^(localhost|127\..*|\[::1\])$/.test(location.hostname);
const door = () => { const first = ME.first; return `<div class="door"><div class="logo"><img src="logo.svg" alt="KalkiDB"></div><div><form data-form="${first ? "first" : "signin"}"><div><h1>${first ? "Create the first user" : "Sign in"}</h1><p class="help">${first ? "This database has no users yet. The first one may do everything, here and in mongosh." : esc(location.host)}</p></div>
${location.protocol === "http:" && !here() ? alert("<b>This connection isn't encrypted.</b> Others on the network could read your password. Start the server with --tlsMode, or come through an SSH tunnel.", "warn") : ""}
<label>Username<input name="user" autocomplete="username" ${first ? 'value="admin"' : ""} required autofocus></label><label>Password<input name="pwd" type="password" autocomplete="${first ? "new-password" : "current-password"}" ${first ? 'minlength="12"' : ""} required>${first ? '<span class="help">At least 12 characters.</span>' : ""}</label><p class="err" role="alert" hidden></p><button class="main">${first ? "Create user and sign in" : "Sign in"}</button><p class="help">${first ? "Only a browser on the server's own machine sees this page." : "Use the name and password of any database user. You see what that user may see."}</p></form></div></div>` };

/** Roles on the database of the files, in words. */
const FILE_RIGHTS = { read: "See stored files", readWrite: "See and change stored files" };
const connTable = () => { const users = ME.auth && D.conns.some(c => c._id.user), most = Math.max(1, ...D.conns.map(c => c.n)); return table(["Program", "Driver", ...users ? ["User"] : [], "Address", ">Connections", ""], D.conns.map(({ _id: c, n }) => `<tr><td><b>${esc(c.app || "Unnamed")}</b></td><td>${esc([c.driver, c.version].map(s => String(s || "").replace(/\|+[^|]{0,1}$|\|$/, "").replaceAll("|", " ")).join(" ").trim())}</td>${users ? `<td>${esc(c.user || "")}</td>` : ""}<td>${esc(c.from || "")}</td><td class="n">${num(n)}</td><td class="wide">${bar(100 * n / most)}</td></tr>`), "No program is connected.") };

async function loadReplication() {
  D.set = null; D.oplog = null;
  if (!ME.set) return;
  D.fresh = false;
  D.set = await look("admin", { replSetGetStatus: 1 }).catch(e => { if (!(D.fresh = e.code === 94)) throw e; return null });
  if (D.fresh) return;
  const end = d => may(list("local", { find: "oplog.rs", sort: { $natural: d }, limit: 1, projection: { ts: 1 }, singleBatch: true }));
  const [first, last, stats] = await Promise.all([end(1), end(-1), may(look("local", { collStats: "oplog.rs" }))]), secs = x => new DataView(x[0].ts.bytes.buffer).getUint32(4, true);
  if (first?.length && last?.length) D.oplog = { secs: secs(last) - secs(first), stats };
}
function replication() {
  if (!ME.set) return head("Replication", "This server is not in a replica set.") + `<p>A replica set keeps the same data on several servers, so that one can fail. Transactions and change streams need one too, if only of one member.</p><section><h2>Start one</h2>${copy("kalkidb --replSet rs0 …")}<p class="help">Add --replSet to the options that this server is started with, then run this once in mongosh:</p>${copy("rs.initiate()")}</section>`;
  const r = D.set;
  if (!r) return head("Replication", `Replica set ${esc(ME.set)}`, btn("reload", "Refresh")) + (D.fresh ? `<p>This server knows the set's name, but not yet its members. Run this once in mongosh, on one member:</p>${copy("rs.initiate()")}` : "");
  const first = r.members.find(m => m.stateStr === "PRIMARY"), ill = r.members.filter(m => m.health !== 1 && !m.self).length;
  const late = m => m === first || !first || !m.optimeDate ? "" : `${num(Math.max(0, (first.optimeDate - m.optimeDate) / 1000), 0)} s`;
  const name = s => s === "PRIMARY" ? "Primary" : s === "SECONDARY" ? "Secondary" : s[0] + s.slice(1).toLowerCase();
  return head("Replication", `Replica set ${esc(r.set)} · ${!first ? state("bad", "No primary: nothing can be written") : ill ? state("warn", `${ill} of ${r.members.length} members can't be reached`) : state("ok", r.members.length === 1 ? "The one member is healthy" : `All ${r.members.length} members are healthy`)}`, btn("reload", "Refresh"))
    + table(["Member", "Role", "State", ">Behind", ">Last heard", ">Running for"], r.members.map(m => `<tr><td><b>${esc(m.name)}</b></td><td>${m.health === 1 || m.self ? esc(name(m.stateStr)) : ""}</td><td>${m.health === 1 || m.self ? state("ok", "Healthy") : state("bad", "Can't be reached")}</td><td class="n">${m.health === 1 || m.self ? late(m) : ""}</td><td class="n">${m.self ? "this server" : m.lastHeartbeatRecv > 0 ? since(m.lastHeartbeatRecv) : "never"}</td><td class="n">${m.uptime ? span(Number(m.uptime)) : ""}</td></tr>`))
    + (D.oplog ? `<section><h2>Change log</h2>${facts([["Reaches back", `${span(D.oplog.secs)}. A member that is away for longer has to copy everything again.`], D.oplog.stats && ["Size", `${size(D.oplog.stats.size)}${D.oplog.stats.maxSize ? ` of ${size(D.oplog.stats.maxSize)}` : ""}`], first?.electionDate && ["Last election", `${since(first.electionDate)}, won by ${esc(first.name)}`]])}</section>` : "");
}

V.connections = {
  load: async () => { D.shy = null; try { const past = S.range === "live" ? pollPast() : null; await Promise.all([past, pollNow(past), pollConns(), pollOps()]) } catch (e) { if (e.code !== 13) throw e; D.shy = e } },
  html: () => head("Connections", D.now && !D.shy ? `${num(D.now.all[CONNS])} open of ${num(D.now.most)} allowed. ${num(D.now.made)} since the server started, ${Number(D.now.refused) ? num(D.now.refused) : "none"} refused.` : "")
    + (D.shy ? alert(explained(D.shy), "info") : `${plot("open")}<section><h2>Programs</h2><div id="conns">${connTable()}</div></section><section><h2>Running now</h2><div id="ops">${opsTable()}</div></section>`) + `<section><h2>Connect a program</h2>${copy(uri("<password>"))}${ME.auth ? '<p class="help">Put the password of the user in place of &lt;password&gt;.</p>' : ""}</section>`,
  tick: n => D.shy ? [] : [pollNow(), ...n % 2 ? [] : [pollOps()], ...n % 5 ? [] : [pollConns()]],
  show: () => { put("conns", connTable()); put("ops", opsTable()); $$(".chart").forEach(chart) },
};
V.users = {
  load: async () => { const [r] = await Promise.all([look("admin", { usersInfo: { forAllDBs: true } }), !D.dbs.length || D.stale ? may(loadNames()) : null]); D.users = r.users.filter(u => !(u.db === "$external" && /^(agent|app|s3)\./.test(u.user))) },
  html: () => head("Users", "The same users sign in here, in mongosh and in your programs.", btn("adduser", "Add user", "main"))
    + (ME.auth ? "" : alert("<b>This server doesn't ask for a sign-in,</b> so users make no difference yet. Create one who may do everything, then start the server with --auth.", "warn"))
    + table(["User", "Database", "Permissions", ""], (D.users || []).map((u, i) => { const me = u.user === ME.user && u.db === ME.db; return `<tr><td><span class="named"><i class="face" aria-hidden="true">${esc((u.user[0] || "?").toUpperCase())}</i><b>${esc(u.user)}</b></span>${me ? ' <span class="help">you</span>' : ""}</td><td>${esc(u.db)}</td><td>${u.roles.map(r => esc(r.role === "root" ? "Everything (root)" : r.db === "kalkidb_files" && FILE_RIGHTS[r.role] || `${r.role} on ${r.db}`)).join(", ") || '<span class="help">Nothing</span>'}</td><td class="n">${u.roles.some(r => r.role === u.user) ? "" : btn("filesright", "Files", "small", i) /* (a key has its own rights) */} ${btn("password", "Change password", "small", i)} ${me ? "" : btn("deluser", "Delete", "small danger", i)}</td></tr>` }), "There are no users yet."),
};
V.agents = { load: loadAgents, html: agents, tick: n => n % 5 || !ME.auth ? [] : [pollDone(), pollWrites()], show: () => { put("waits", waitList()); put("writes", writeTable()); put("nwaits", waitCount()); put("agents", agentTable()); put("done", doneTable(D.done)) } };
V["api-keys"] = { load: loadKeys, html: apiKeys, tick: n => n % 5 || !ME.auth ? [] : [loadKeys()], show: () => put("keys", keyTable()) };
V.replication = { load: loadReplication, html: replication };
V.server = {
  load: async () => {
    // dbStats tells of the disk, and needs the name of a database that this user may read
    const known = !D.dbs.length || D.stale ? may(loadNames()) : null, onDisk = Promise.resolve(known).then(() => D.dbs.length ? may(look(D.dbs[0], { dbStats: 1 })) : null);
    const [all, host, opts, disk, log, tls, saved] = await Promise.all([may(look("admin", { listDatabases: 1 })), may(look("admin", { hostInfo: 1 })), may(look("admin", { getCmdLineOpts: 1 })), onDisk, may(look("admin", { getLog: "global" })), ME.tls ? may(look("admin", { serverStatus: 1, none: true, security: 1 })) : null, may(loadSaved().then(() => true)), loadStoredLine()]);
    Object.assign(D, { host, opts, disk, tls: tls?.security, used: all?.totalSize, maySave: saved, log: log?.log.map(l => { try { return JSON.parse(l) } catch { return null } }).filter(Boolean).reverse() });
  },
  html: () => head("Server", `KalkiDB ${esc(ME.version)}, speaks the MongoDB 9.0 protocol`)
    + `<div class="two"><section><h2>This server</h2>${facts([["Address", esc(address())], D.opts && ["Data folder", esc(D.opts.parsed.storage?.dbPath || "")], D.disk && ["Disk", `${D.used != null ? `${size(D.used)} used by the database, ` : ""}${size(D.disk.fsTotalSize - D.disk.fsUsedSize)} free of ${size(D.disk.fsTotalSize)}`], O.d?.buckets.length && ["Files", storedFact()], D.host && ["Machine", `${many(D.host.system.numCores, "core")}, ${size(Number(D.host.system.memLimitMB) * 1048576)} of memory, ${esc(D.host.os.name)} ${esc(D.host.os.version)}`],
      ["Sign-in", ME.auth ? state("ok", "Required") : state("warn", "Off: start with --auth to require it")], ["Encryption", ME.tls ? state("ok", D.tls?.SSLServerCertificateExpirationDate ? `On, certificate valid until ${D.tls.SSLServerCertificateExpirationDate.toLocaleDateString("en-GB", { day: "numeric", month: "short", year: "numeric" })}` : "On") : '<span class="help">Off</span>'], D.maySave && ["Backup", savedFact()]])}${D.host ? "" : `<p class="help">Your user may see no more than this.</p>`}</section>
<section><h2>Back up and restore</h2><p class="help">Run these on any machine that has MongoDB's tools.${ME.auth ? " They ask for the password." : ""}</p>${copy(`mongodump --uri "${uri()}" --gzip --archive=backup.gz`)}${copy(`mongorestore --uri "${uri()}" --gzip --archive=backup.gz`)}</section></div>
${D.log ? `<section><div class="head"><h2>Log</h2><div class="row"><label class="search"><input id="logq" placeholder="Search the log" aria-label="Search the log" value="${esc(S.log)}"></label>${btn("logs", "Download")}</div></div><div id="log">${logRows()}</div></section>` : ""}`,
};

Object.assign(ACT, {
  signout: async () => { await api("signout"); const t = localStorage.getItem("theme"); localStorage.clear(); if (t) localStorage.setItem("theme", t); location.reload() },
  adduser: () => ask("Add user", `<label>Username<input name="user" autocomplete="off" required></label><label>Password<input name="pwd" type="password" autocomplete="new-password" minlength="12" required><span class="help">At least 12 characters.</span></label><label>Permissions<select name="role"><option value="read">Read</option><option value="readWrite" selected>Read and write</option><option value="dbOwner">Read, write, and manage collections and users</option><option value="clusterMonitor">See what the server does</option><option value="files read">See stored files</option><option value="files readWrite">See and change stored files</option><option value="root">Everything, in every database</option></select></label><label>In database<input name="db" list="dbs" value="${esc(D.dbs.find(d => !HIDDEN.has(d)) || "")}" autocomplete="off"><datalist id="dbs">${D.dbs.map(d => `<option>${esc(d)}</option>`).join("")}</datalist></label>`, "Add user", async f => {
    const user = f.get("user").trim(), [role, files] = f.get("role").split(" ").reverse(), whole = role === "root" || role === "clusterMonitor", db = files ? "kalkidb_files" : f.get("db").trim();
    if (!whole && !db) throw Error("Name the database.");
    await cmd("admin", { createUser: user, pwd: f.get("pwd"), roles: [{ role, db: whole ? "admin" : db }] }); await again(); say(`User ${user} added.`);
  }),
  filesright: a => {
    const u = D.users[a], has = u.roles.filter(r => r.db === "kalkidb_files" && FILE_RIGHTS[r.role]).map(r => r.role), now = has.includes("readWrite") ? "readWrite" : has[0] || "";
    ask(`Stored files for ${esc(u.user)}`, `<label>May do with files on this dashboard<select name="role">${Object.entries({ "": "Nothing", ...FILE_RIGHTS }).map(([k, t]) => `<option value="${k}" ${k === now ? "selected" : ""}>${t}</option>`).join("")}</select></label><p class="help">It holds for the files of all buckets, and at once.${u.roles.some(r => /^(root|read|readWrite)(AnyDatabase)?$/.test(r.role) && r.db === "admin") ? " Another role of this user may allow more." : ""}</p>`, "Save", async f => {
      const to = f.get("role"), gone = has.filter(r => r !== to), roles = all => all.map(role => ({ role, db: "kalkidb_files" }));
      if (to && !has.includes(to)) await cmd(u.db, { grantRolesToUser: u.user, roles: roles([to]) });
      if (gone.length) await cmd(u.db, { revokeRolesFromUser: u.user, roles: roles(gone) });
      await again(); say("Saved.");
    });
  },
  password: a => { const u = D.users[a]; ask(`New password for ${esc(u.user)}`, `<label>Password<input name="pwd" type="password" autocomplete="new-password" minlength="12" required><span class="help">At least 12 characters.</span></label><p class="help">Programs that sign in as this user need the new password for their next connection.</p>`, "Change password", async f => {
    await cmd(u.db, { updateUser: u.user, pwd: f.get("pwd") });
    if (u.user === ME.user && u.db === ME.db) await api("signin", { user: u.user, db: u.db, pwd: f.get("pwd") }); // the change has ended this sign-in
    say("Password changed.");
  }) },
  deluser: a => { const u = D.users[a]; sure(`Delete user ${esc(u.user)}?`, "Programs that sign in as this user lose access at once.", u.user, "Delete user", async () => { await cmd(u.db, { dropUser: u.user }); await again(); say("User deleted.") }) },
  newagent: async () => {
    await formNames();
    ask("New agent", agentForm({ expires: new Date(Date.now() + 90 * 86400000) }), "Create agent", async f => { const r = await askAgents("new", agentFrom(f)); await again(); showKey("The new agent's key", r.key) });
  },
  newkey: async () => {
    await formNames();
    ask("New API key", keyForm({}), "Create key", async f => { const o = keyFrom(f), r = await askKeys("new", o); await again(); showApiKey("The new key", r.key, o.access) });
  },
  apikey: (i, tr) => {
    const k = D.keys[i];
    openSide(esc(k.label), `<div class="row">${btn("editkey", "Change", "main", i)}${btn("stopkey", k.stopped ? "Start again" : "Stop", "", i)}${btn("renewkey", "New key", "", i)}${btn("delkey", "Delete", "danger", i)}</div>
${facts([["State", keyState(k)], ...k.access.map((a, n) => [n ? "" : "Permissions", `${esc(keyPlace(a))}<br><span class="help">${KEY_MAY[a.level]}</span>`]), ["Limits", `${many(k.limits.seconds, "second")} for a command; ${many(k.limits.minute, "command")} a minute, ${num(k.limits.once)} at a time`], k.from.length && ["Addresses", esc(k.from.join(", "))], ["Commands", `${num(k.calls)} since the server started`], ["Expires", k.expires ? day(k.expires) : "Never"], ["Created", `${day(k.created)} by ${esc(k.owner)}`]])}`, tr);
  },
  editkey: async i => { const k = D.keys[i]; await formNames(); ask(`Change ${esc(k.label)}`, keyForm(k), "Save", async f => { await askKeys("change", { id: k.id, ...keyFrom(f) }); await again(); say("Saved. It holds from the next command.") }) },
  stopkey: async i => { const k = D.keys[i]; await askKeys("stop", { id: k.id, stopped: !k.stopped }); await again(); say(k.stopped ? "The key works again." : "Stopped. The next command is refused.") },
  renewkey: i => { const k = D.keys[i]; ask("Make a new key?", `<p>The key that ${esc(k.label)} has now stops working at once. What it may do stays as it is.</p>`, "Make a new key", async () => { const r = await askKeys("key", { id: k.id }); await again(); showApiKey("The new key", r.key, k.access) }) },
  delkey: i => { const k = D.keys[i]; sure(`Delete key ${esc(k.label)}?`, "Programs that use it are refused at once.", k.label, "Delete key", async () => { await askKeys("delete", { id: k.id }); await again(); say("Key deleted.") }) },
  addkeyplace: (a, b) => b.parentNode.insertAdjacentHTML("beforebegin", keyRow()),
  agent: async (i, tr) => {
    const a = D.agents[i], [{ log }, { writes }] = await Promise.all([askAgents("log", { id: a.id, recent: true }), askAgents("writes", { agent: a.id, most: 50 })]);
    openSide(esc(a.label), `<div class="row">${btn("editagent", "Change", "main", i)}${btn("stopagent", a.stopped ? "Start again" : "Stop", "", i)}${btn("rekey", "New key", "", i)}${btn("delagent", "Delete", "danger", i)}</div>
${facts([["State", agentState(a)], ["Permissions", powers(a)], ...a.access.map((x, i) => [i ? "" : "Collections", `${esc(placeText(x))}<br><span class="help">${mayText(x)}</span>`]), ["Limits", `${many(a.limits.seconds, "second")}, ${many(a.limits.docs, "document")} and ${num(a.limits.kb)} KB for a call; ${many(a.limits.minute, "call")} a minute, ${num(a.limits.once)} at a time${writesOf(a).some(m => m !== "off") ? `; can change ${many(a.limits.writes, "document")} at once` : ""}`], a.scans && ["Large collections", "May be read from end to end"], a.from.length && ["Addresses", esc(a.from.join(", "))], ["Expires", a.expires ? day(a.expires) : "Never"], ["Created", `${day(a.created)} by ${esc(a.owner)}`]])}
<section><h3>What it changed</h3>${writes.filter(w => w.kind != null).map(w => `<div class="did"><div class="row">${btn("write", WRITE[w.act] || esc(w.act), "link", w._id)}<span>${esc(plain(placeOf(w)))}</span>${wstate(w)}</div><p class="help">${since(w.at)}${w.done == null ? "" : ` · ${many(w.done, "document")}`}</p></div>`).join("") || '<p class="help">Nothing yet.</p>'}</section>
<section><h3>Calls</h3>${doneList(log)}</section>`, tr);
  },
  editagent: async i => { const a = D.agents[i]; await formNames(); ask(`Change ${esc(a.label)}`, agentForm(a), "Save", async f => { await askAgents("change", { id: a.id, ...agentFrom(f) }); await again(); say("Saved. It holds from the agent's next call.") }) },
  stopagent: async i => { const a = D.agents[i]; await askAgents("stop", { id: a.id, stopped: !a.stopped }); await again(); say(a.stopped ? "The agent can call again." : "Stopped. Its next call is refused.") },
  stopagents: () => ask("Stop all agents?", "<p>Their next calls are refused. You can start each one again, with the key that it has.</p>", "Stop all", async () => { await askAgents("stopAll"); await again(); say("All agents are stopped.") }),
  rekey: i => { const a = D.agents[i]; ask("Make a new key?", `<p>The key that ${esc(a.label)} has now stops working at once. What it may do stays as it is.</p>`, "Make a new key", async () => { const r = await askAgents("key", { id: a.id }); await again(); showKey("The new key", r.key) }) },
  delagent: i => { const a = D.agents[i]; sure(`Delete agent ${esc(a.label)}?`, "Its key stops working at once. What it did stays on this page.", a.label, "Delete agent", async () => { await askAgents("delete", { id: a.id }); await again(); say("Agent deleted.") }) },
  write: async (id, tr) => {
    const r = await askAgents("write", { write: id }), w = r.write, waits = w.state === "waiting", gone = /^(delete|drop)/.test(w.act), own = w.kind == null;
    openSide(WRITE[w.act] || esc(w.act), `${waits ? `<div class="row">${btn("approve", gone ? `Approve: ${w.act}` : "Approve", gone ? "danger" : "main", id)}${btn("refuse", "Refuse", "", id)}</div><p class="help">Nothing has been changed yet. If you approve, it happens with your own rights and under your name.</p>` : ""}
${facts([["State", wstate(w)], w.why && [w.state === "refused" ? "Reason" : "Why", esc(plain(w.why))], ["Agent", esc(plain(w.label))], !own && ["Program", esc(plain([w.client, w.from].filter(Boolean).join(", ")))], w.db && ["Collection", `<b>${esc(plain(placeOf(w)))}</b>`],
  !own && (Number(w.count) || /^(insert|update|delete)$/.test(w.act)) && [waits ? "Documents" : "Documents found", num(w.count)], !own && w.done != null && /^(insert|update|delete)$/.test(w.act) && ["Changed", `${num(w.done)}${Number(w.skipped) ? `. ${num(w.skipped)} left as they were: they no longer fitted, needed no change, or others kept changing them` : ""}`],
  ["When", `${w.at.toLocaleString("en-GB")}`], w.by && [w.state === "refused" ? "Refused by" : own ? "By" : "Approved by", `${esc(w.by)}${w.decided ? `, ${w.decided.toLocaleString("en-GB")}` : ""}`], w.approval === false && ["Approval", "Not needed: this agent is allowed to"]])}
${r.closed ? alert("Your user may not read this collection, so its documents aren't shown.", "info") : `${w.asked && w.asked !== "{}" ? `<section><h3>${own ? "What it may do from then on" : "What it asked for"}</h3><pre>${esc(pretty(w.asked))}</pre></section>` : ""}
${waits && w.sample?.length ? `<section><h3>${Number(w.count) > w.sample.length ? `The first ${w.sample.length} of ${num(w.count)} documents` : "The documents"} as they are now</h3>${w.sample.map(s => `<pre>${esc(pretty(s))}</pre>`).join("")}</section>` : ""}
${r.changes?.length ? `<section><div class="row"><h3>Before and after</h3>${btn("savewrite", "Download", "small", id)}</div>${w.state === "interrupted" ? '<p class="help">The server stopped in the middle. A document with no line for its new values may or may not have been changed.</p>' : ""}<div class="diffs">${changesOf(id, r, 0)}</div></section>` : ""}`}`, tr.matches("tr") ? tr : tr.closest("tr"));
  },
  morechanges: async (a, b) => { const [id, from] = a.split(" "), r = await askAgents("write", { write: id, skip: +from }); b.parentNode.outerHTML = changesOf(id, r, +from) },
  oldwrites: async () => { S.trail = 1000; await pollWrites(); put("writes", writeTable()) },
  /** One change with all of its documents, as a file. */
  savewrite: async id => {
    let r = await askAgents("write", { write: id }), all = [...r.changes];
    const { asked, sample, ...w } = r.write;
    while (r.more) { r = await askAgents("write", { write: id, skip: all.length }); all.push(...r.changes) }
    const text = `{"change":${JSON.stringify(w, (_, v) => typeof v === "bigint" ? Number(v) : v)},\n"asked":${asked || "{}"},\n"documents":[\n${all.map(c => `{${["before", "after"].filter(k => c[k]).map(k => `"${k}":${c[k]}`).join(",")}}`).join(",\n")}\n]}\n`;
    const a = document.createElement("a"); a.href = URL.createObjectURL(new Blob([text], { type: "application/json" })); a.download = `agent-change-${id}.json`; a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 10000);
  },
  approve: async (id, b) => {
    b.disabled = true;
    try { const r = await askAgents("approve", { write: id }); await again(); say(Number(r.done) || Number(r.skipped) ? `Approved. ${many(r.done, "document")} changed.` : "Approved and done.") } catch (e) { await again(); throw e }
  },
  refuse: id => ask("Refuse this change?", `<label>Reason<input name="why" maxlength="500" autocomplete="off" placeholder="Not needed"><span class="help">The agent reads it, so it can tell it what to do instead.</span></label>`, "Refuse", async f => { await askAgents("refuse", { write: id, why: f.get("why") }); await again(); say("Refused. Nothing was changed.") }),
  addplace: (_, b) => b.parentNode.insertAdjacentHTML("beforebegin", placeRow()),
  dropplace: (_, b) => b.closest(".place").remove(),
});
Object.assign(FORMS, {
  signin: f => enter("signin", f),
  first: f => enter("first", f),
});
/** Starts the page afresh, so that nothing is left of what another user saw. */
async function enter(path, f) { await api(path, { user: f.get("user"), pwd: f.get("pwd") }); location.reload() }

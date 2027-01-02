"use strict";
// The page Logs: what the log files hold of a time frame, see src/commands/diary.rs and docs/logs.md. Lines come as the server wrote them.
(() => {
const FRAMES = { 15: "15 min", 60: "1 hour", 360: "6 hours", 1440: "24 hours", 10080: "7 days" };
const L = { frame: "60", text: "", kind: "", area: "", live: true, from: 0, to: 0, most: 100, at: "", is: "", lines: [], wrong: "", files: true, fold: true, same: "", seen: 0 };
/** Lines are numbered as they come, so that a line stays the same one while others come in above it. */
let count = 0;
/** More than this many lines are not kept here: the newest count. */
const KEPT = 20000;
/** Kinds of lines, each with its colour: failures and what is slow stand out, all else is calm. */
const KINDS = { failed: ["Errors", "log-bad"], warned: ["Warnings", "log-warn"], slow: ["Slow queries", "log-slow"], minute: ["Load", "log-calm"], server: ["Server", "log-calm"] };
const kindOf1 = l => l.id === 51803 ? "slow" : l.id === 70010 || l.id === 70011 || /[EF]/.test(l.s) ? "failed" : l.s === "W" ? "warned" : l.id === 70030 ? "minute" : "server";
const AREA = { COMMAND: "Commands", CONTROL: "Server", STORAGE: "Storage", REPL: "Replication", INDEX: "Indexes", STATS: "Load", RECOVERY: "Recovery", BACKUP: "Backup", NETWORK: "Network", ACCESS: "Sign-in", TOOL: "Tools" };
/** Text of the server's JSON as the shell shows it: dates stand in objects of their own. */
const tidy = v => Array.isArray(v) ? v.map(tidy) : v && typeof v === "object" ? "$date" in v ? new Date(v.$date) : Object.fromEntries(Object.entries(v).map(([k, x]) => [k, tidy(x)])) : v;
const plainText = c => show(c).replace(/"\?[\w ]*"/g, "?");
/** The command with the collection and what it looks for, without the rest. */
function asked(c = {}) { const { cursor, lsid, ordered, ...x } = c, name = Object.keys(x)[0]; if (!name) return ""; const { [name]: _, ...rest } = x; return `${name} ${Object.keys(rest).length ? plainText(rest) : ""}` }
function lineOf(text) {
  let l; try { l = JSON.parse(text) } catch { return null }
  const a = l.attr || {}, o = { t: +new Date(l.t.$date), s: l.s, id: l.id, area: AREA[l.c] || l.c, msg: l.msg, attr: l.attr, more: "", took: a.durationMillis, kind: kindOf1(l), raw: text, by: l.ctx };
  if (l.id === 51803) [o.msg, o.more] = [a.ns || "Slow query", asked(a.command)];
  else if (l.id === 70010 || l.id === 70011) [o.msg, o.more] = [a.errMsg || l.msg, [a.ns, a.errName, a.appName].filter(Boolean).join(" · ")];
  else if (l.id === 70030) { const n = Object.values(a.operations || {}).reduce((x, y) => x + y, 0); [o.msg, o.more] = [`${many(n, "operation")} in a minute`, [a.failed && `${num(a.failed)} failed`, a.slow && `${num(a.slow)} slow`, a.processorPercent != null && `processor ${num(a.processorPercent)}%`, a.memoryMB != null && `memory ${num(a.memoryMB)} MB`, a.connections != null && many(a.connections, "connection")].filter(Boolean).join(" · ")] }
  else if (l.id === 70020) [o.msg, o.more] = [l.msg, [a.ns, a.documents != null && many(a.documents, "document"), a.indexes && many(a.indexes.length, "index").replace("indexs", "indexes")].filter(Boolean).join(" · ")];
  o.key = `${o.kind}|${o.msg}|${o.more}`;
  o.find = `${o.msg} ${o.more} ${l.msg} ${text}`.toLowerCase();
  return o;
}
async function linesOf(from, to) {
  let r;
  try { r = await fetch("/api/logs", { method: "POST", headers: { "Content-Type": "application/bson" }, body: encode({ from, to }) }) } catch { throw new Refused("Can't reach the server. Check that it is running.", "gone") }
  if (!r.ok) { const t = await r.text(); throw new Refused(t, r.status === 403 ? 13 : r.status) }
  return r;
}
const newest = all => all.filter(l => l && l.id !== 70000 && l.t >= L.start).map(l => { l.n ||= ++count; return l }).sort((a, b) => b.t - a.t).slice(0, KEPT);
async function loadLogs() {
  readAddress();
  await loadLines(); L.seen = count;
}
async function loadLines() {
  const to = Date.now(), from = to - L.frame * 60000;
  Object.assign(L, { start: from, until: to, wrong: "", files: true });
  try { L.lines = newest((await (await linesOf(new Date(from), new Date(to + 1000))).text()).split("\n").filter(Boolean).map(lineOf)) } catch (e) {
    if (e.code === "gone" || e.code === 401 || e.code === 13) throw e;
    if (!/keeps no log files/.test(e.message)) { L.lines = []; L.wrong = e.message; return }
    // without files there are the last lines that it said
    L.files = false; L.lines = newest(((await may(look("admin", { getLog: "global" })))?.log || []).map(lineOf));
  }
}
/** What was written since the newest line, and again its millisecond, as more may have come in it. */
async function follow() {
  const to = Date.now(), last = L.lines[0]?.t ?? L.start;
  if (!L.files || L.wrong) return loadLogs();
  const more = (await (await linesOf(new Date(last), new Date(to + 1000))).text()).split("\n").filter(Boolean).map(lineOf).filter(l => l && l.t >= last), known = new Set(L.lines.filter(l => l.t === last).map(l => l.raw));
  L.until = to; L.start = to - L.frame * 60000;
  L.lines = newest([...more.filter(l => !known.has(l.raw)), ...L.lines]);
}

// ---- what is in a line ----
/** What its fields are called here. Those that are not among them keep the name they have in the line. */
const FIELDS = { appName: "Program", ns: "Collection", user: "User", remote: "Address", connection: "Connection", errName: "Error", errCode: "Error number", type: "Kind of command", planSummary: "Plan", durationMillis: "Took", docsExamined: "Documents read", keysExamined: "Index keys read", nreturned: "Returned", reslen: "Size of the answer", queryHash: "Query" };
/** Its fields one by one: those inside of others as a.b, and a list as one value. An address is the same one whatever its port. */
function fieldsOf(l) {
  if (l.fields) return l.fields;
  const o = l.fields = new Map(), walk = (v, path) => { for (const [k, x] of Object.entries(v)) if (x && typeof x === "object" && !Array.isArray(x) && !("$date" in x) && Object.keys(x).length) walk(x, `${path}${k}.`); else o.set(path + k, x && typeof x === "object" ? show(tidy(x)).replace(/"(\?[\w ]*)"/g, "$1") : x) };
  walk(l.attr || {}, "");
  if (o.has("remote")) o.set("remote", String(o.get("remote")).replace(/^(.+):\d+$/, "$1"));
  if (/^conn\d/.test(l.by)) o.set("connection", l.by.slice(4));
  return o;
}
/** What the fields have to be, as [field, how, value]. They stand in the address as JSON. */
const HOW = { is: (a, b) => a === b, not: (a, b) => a !== b, least: (a, b) => a >= b, under: (a, b) => a < b };
let wanted = [], wantedOf = "";
function rules() {
  if (wantedOf !== L.is) { wantedOf = L.is; try { wanted = JSON.parse(L.is || "[]").filter(w => Array.isArray(w) && typeof w[0] === "string" && Object.hasOwn(HOW, w[1])) } catch { wanted = [] } }
  return wanted;
}
const setRules = all => { L.is = all.length ? JSON.stringify(all) : ""; L.most = 100 };
const fieldName = k => FIELDS[k] || k;
const fieldValue = (k, v) => k === "connection" || /Code$/.test(k) ? String(v) : k === "durationMillis" ? took(1000 * v) : k === "reslen" ? size(v) : typeof v === "number" ? num(v) : String(v);
const filtersSet = () => chipRow(rules().map(([k, how, v], i) => ({ name: esc(plain(fieldName(k))), value: { is: "", not: "not ", least: "at least ", under: "under " }[how] + esc(plain(fieldValue(k, v))), act: "lturn", drop: "ldrop", arg: i })), "lnone");

// ---- what it looks like ----
const inFrame = l => !L.to || l.t >= L.from && l.t <= L.to;
const says = l => L.text.toLowerCase().split(/\s+/).every(w => l.find.includes(w));
const from = l => !L.area || l.area === L.area;
/** Whether its fields are as they have to be. `but`: a field that doesn't matter now, for counting what else it could be. */
const fitsRules = (l, but) => rules().every(([k, how, v]) => k === but && how === "is" || HOW[how](fieldsOf(l).get(k), v));
const picks = (l, but) => (!L.kind || l.kind === L.kind) && from(l) && (!L.same || l.key === L.same) && inFrame(l) && says(l) && fitsRules(l, but);
/** The lines of the list. Errors and warnings that say the same are one line, the newest, with how many there were. */
function shown() {
  const all = L.lines.filter(l => l.n <= L.seen && picks(l));
  if (!L.fold || L.same) return all.map(l => ({ l, n: 1 }));
  const first = new Map(), o = [];
  for (const l of all) { const has = /^(failed|warned)$/.test(l.kind) && first.get(l.key); if (has) { has.n++; has.since = l.t } else { const x = { l, n: 1 }; first.set(l.key, x); o.push(x) } }
  return o;
}
const fresh = () => L.lines.filter(l => l.n > L.seen && picks(l)).length;
const at = t => new Date(t).toLocaleTimeString("en", { hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false }) + `<i>.${String(t % 1000).padStart(3, "0")}</i>`;
const dayOf = t => new Date(t).toLocaleDateString("en-GB", { weekday: "long", day: "numeric", month: "long" });
const frames = () => `<select class="log-short" data-change="lframe" aria-label="Time range">${Object.entries(FRAMES).map(([k, t]) => `<option value="${k}" ${L.frame === k ? "selected" : ""}>Last ${t}</option>`).join("")}</select><span class="log-long">${seg("Time range", "lframe", FRAMES, L.frame)}</span>`;
/** What can be chosen beside the lines: a kind, and a part of the server, each with how many lines it has of what else is chosen. */
function kinds() {
  const all = L.lines.filter(l => inFrame(l) && says(l) && fitsRules(l) && (!L.same || l.key === L.same)), ofKind = all.filter(from), ofArea = all.filter(l => !L.kind || l.kind === L.kind);
  const count = (of, f) => of.reduce((n, l) => n + f(l), 0), areas = [...new Set([...all.map(l => l.area), ...L.area ? [L.area] : []])].map(a => [a, count(ofArea, l => l.area === a)]).sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1));
  const pick = (act, k, t, n, now, tone) => `<button type="button" data-act="${act}" data-arg="${esc(k)}" aria-pressed="${now}" class="${n || now ? "" : "none"}">${tone ? `<i class="${tone}"></i>` : ""}<b>${esc(t)}</b><span>${num(n)}</span></button>`;
  return `<div class="log-kinds" role="group" aria-label="Kind of line"><h3>Kind</h3>${[["", ["All lines", ""]], ...Object.entries(KINDS)].map(([k, [t, tone]]) => pick("lkind", k, t, k ? count(ofKind, l => l.kind === k) : ofKind.length, L.kind === k, tone)).join("")}</div>
<div class="log-kinds" role="group" aria-label="Part of the server"><h3>Part of the server</h3>${areas.map(([a, n]) => pick("larea", a, a || "Other", n, L.area === a)).join("")}</div>${["appName", "ns"].map(k => {
    const all = new Map(), now = rules().find(r => r[0] === k && r[1] === "is")?.[2];
    for (const l of L.lines) { const v = fieldsOf(l).get(k); if (v && picks(l, k)) all.set(v, (all.get(v) || 0) + 1) }
    if (now !== undefined && !all.has(now)) all.set(now, 0);
    return all.size ? `<div class="log-kinds log-far" role="group" aria-label="${FIELDS[k]}"><h3>${FIELDS[k]}</h3>${[...all].sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1)).slice(0, 7).map(([v, n]) => pick("lis", JSON.stringify([k, v]), plain(v), n, v === now)).join("")}</div>` : "";
  }).join("")}`;
}
const LEVEL = { failed: "Error", warned: "Warning", slow: "Slow" };
/** The line in the panel, if one is open. */
const openLine = () => side.hidden || !$("#log-one") ? null : L.lines.find(l => l.raw === L.at);
const rowOf = l => l && $(`#lrows [data-act=lopen][data-arg="${l.n}"]`);
function lineRow({ l, n, since: from }) {
  const open = openLine() === l;
  return `<div class="log-line ${KINDS[l.kind][1]}"><button type="button" data-act="lopen" data-arg="${l.n}" aria-expanded="${open}" class="${open ? "on" : ""}"><time>${at(l.t)}</time><span class="level">${LEVEL[l.kind] || "Info"}</span><span class="area">${esc(l.area)}</span><span class="text"><b>${esc(l.msg)}</b>${n > 1 ? `<em title="The first at ${clock(from, "live")}">× ${num(n)}</em>` : ""}${l.more ? ` <span>${esc(l.more)}</span>` : ""}</span>${l.took >= 1 ? `<span class="took">${took(1000 * l.took)}</span>` : "<span></span>"}</button></div>`;
}
// ---- one line, in the panel ----
SIGNS.without = '<circle cx="12" cy="12" r="8.5"/><path d="M6 18L18 6"/>';
/** A time around a moment, for the address of another page. */
const around = (t, mins) => `from=${Math.round(t - mins * 60000)}&to=${Math.round(t + mins * 60000)}`;
function lineFacts(l) {
  const all = [...fieldsOf(l)], known = Object.keys(FIELDS), rank = k => known.indexOf(k) + 1 || 99;
  return all.sort((a, b) => rank(a[0]) - rank(b[0])).map(([k, v]) => {
    const n = typeof v === "number" && !/Code$/.test(k), has = how => rules().some(r => r[0] === k && r[1] === how && r[2] === v), one = (how, sign, name) => signBtn("lrule", sign, name, JSON.stringify([k, how, v]), `ghost small ${has(how) ? "set" : ""}`).replace("<button", `<button aria-pressed="${has(how)}"`);
    return `<div><dt ${FIELDS[k] ? "" : 'class="mono"'}>${esc(plain(fieldName(k)))}</dt><dd class="${/^(command|planSummary|queryHash|ns)/.test(k) ? "mono" : ""}">${v === "" ? '<span class="help">Empty</span>' : esc(plain(fieldValue(k, v)))}</dd><dd class="log-does">${n ? one("least", "up", "Only as much or more").replace(/<svg.*<\/svg>/, "≥") + one("under", "down", "Only less").replace(/<svg.*<\/svg>/, "&lt;") : one("is", "filter", "Only lines with this") + one("not", "without", "Only lines without this")}</dd></div>`;
  }).join("");
}
function lineSide() {
  const l = L.lines.find(l => l.raw === L.at);
  if (!l) return '<p class="help">This line is no longer among those shown.</p>';
  const i = L.lines.indexOf(l), near = L.lines.slice(Math.max(0, i - 3), i + 4), slow = l.kind === "slow" && D.slow.find(g => g.ns === l.attr.ns && g.first.queryHash && g.first.queryHash === l.attr.queryHash), like = l.kind === "failed" || l.kind === "warned" ? L.lines.filter(x => x.key === l.key) : [];
  return `<div class="log-what ${KINDS[l.kind][1]}"><p><span class="level">${LEVEL[l.kind] || "Info"}</span><time>${new Date(l.t).toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short" })}, ${at(l.t)}</time></p><b>${esc(l.msg)}</b>${l.more ? `<p class="${l.kind === "slow" ? "mono" : "help"}">${esc(l.more)}</p>` : ""}${like.length > 1 ? `<p class="help">It was said ${many(like.length, "time")} since ${clock(like.at(-1).t, "live")}.</p>` : ""}</div>
<div class="row">${slow ? `<a class="btn small main" href="#slow-queries/${slow.id}">Why it is slow</a>` : ""}${like.length ? btn("lsame", like.length > 1 ? `Show all ${num(like.length)}` : "Only lines like this", "small", l.n) : ""}<a class="btn small" href="#metrics/?${around(l.t, 5)}">Metrics at this time</a>${btn("copy", "Copy line", "small", l.raw)}</div>
${fieldsOf(l).size ? `<section><h3>What it holds</h3><dl class="log-fields">${lineFacts(l)}</dl></section>` : ""}
<section><div class="head"><h3>Before and after it</h3>${btn("laround", "Show the minute around it", "small", l.n)}</div><ol class="log-near">${near.map(x => `<li><button type="button" class="${KINDS[x.kind][1]}" ${x === l ? 'aria-current="true"' : ""} data-act="lopen" data-arg="${x.n}"><time>${at(x.t)}</time><span class="cut"><b>${esc(x.msg)}</b> ${esc(x.more)}</span></button></li>`).join("")}</ol></section>
<details><summary>The line as it was written</summary><pre>${l.attr ? paint(show(tidy(JSON.parse(l.raw)), true)) : esc(l.raw)}</pre></details>`;
}
/** Shows a line in the panel, which stays as it is when it is there already. */
function showLine(l, focus = true) {
  L.at = l.raw;
  if (!side.hidden && $("#log-one")) { const open = $("#log-one details")?.open; put("log-one", lineSide()); if (open) $("#log-one details").open = true; side.scrollTop = 0 }
  else openSide("Log line", `<div id="log-one" class="col">${lineSide()}</div>`, null, { cls: "log-panel", right: signBtn("lstep", "up", "Newer line", "-1", "ghost") + signBtn("lstep", "down", "Older line", "1", "ghost") });
  renew();
  const row = rowOf(l); if (row) { back = row; if (focus) row.scrollIntoView({ block: "nearest" }) }
}
/** All that was written in the minute around a line, with that line in the middle of the window. */
function showAround(l) { renew(); const row = rowOf(l); row?.scrollIntoView({ block: "center" }); row?.focus({ preventScroll: true }) }
/** To the next line of the list, from the one in the panel. */
function step(by) {
  const all = shown().slice(0, L.most).map(x => x.l), i = all.findIndex(l => l.raw === L.at), l = all[i < 0 ? 0 : i + by];
  if (l) showLine(l);
}
addEventListener("keydown", e => {
  const by = { ArrowDown: 1, j: 1, ArrowUp: -1, k: -1 }[e.key];
  if (!by || e.ctrlKey || e.metaKey || e.altKey || where() !== "logs" || dlg.open || e.target.closest?.("input,select,textarea,pre,[role=menu]")) return;
  const row = e.target.closest?.("#lrows [data-act=lopen]");
  if (openLine()) { e.preventDefault(); step(by) }
  else if (row) { const all = $$("#lrows [data-act=lopen]"), to = all[all.indexOf(row) + by]; if (to) { e.preventDefault(); to.focus() } }
});
function rows() {
  const all = shown(); let day0 = "";
  return !all.length ? `<div class="log-none"><p>${L.lines.length ? "No line fits this." : "Nothing was written in this time."}</p>${L.lines.length ? btn("lclear", "Show all lines", "small") : ""}</div>` : all.slice(0, L.most).map(x => { const d = dayOf(x.l.t), h = d === day0 ? "" : `<h3>${d}</h3>`; day0 = d; return h + lineRow(x) }).join("") + (all.length > L.most ? `<div class="q-more">${btn("lmore", `Show ${num(Math.min(200, all.length - L.most))} more of ${num(all.length)}`, "small")}</div>` : "");
}
/** How many lines there were at each time. What failed stands at the bottom, where it is easiest to compare. */
const LAYERS = [["failed", "var(--error)"], ["warned", "var(--warn)"], ["slow", "var(--c3)"], ["other", "var(--edge)"]];
function drawBars() {
  const box = $("[data-loglines]"), svg = box && $("svg", box), W = svg?.clientWidth, H = svg?.clientHeight;
  if (!W) return;
  const T = 20, B = H - 22, first = L.start, last = L.until, n = Math.min(90, Math.floor(W / 9)), step = (last - first) / n, bins = Array.from({ length: n }, () => ({ failed: 0, warned: 0, slow: 0, other: 0 }));
  for (const l of L.lines) if (says(l) && (!L.kind || L.kind === l.kind) && (!L.same || L.same === l.key) && from(l) && fitsRules(l)) { const b = bins[Math.min(n - 1, Math.floor((l.t - first) / step))]; if (b) b[l.kind in b ? l.kind : "other"]++ }
  const sum = b => b.failed + b.warned + b.slow + b.other, most = Math.max(4, ...bins.map(sum)), w = W / n;
  let o = `<path d="M0 ${B + .5}H${W}" stroke="var(--line)"/>`;
  bins.forEach((b, i) => { let y = B; for (const [k, c] of LAYERS) if (b[k]) { const h = Math.max(2, (B - T) * b[k] / most); y -= h; o += `<rect x="${(i * w + 1).toFixed(1)}" y="${y.toFixed(1)}" width="${(w - 2).toFixed(1)}" height="${h.toFixed(1)}" fill="${c}"/>` } });
  // the time before the oldest line of a young server, and each start
  const begin = L.lines.at(-1)?.t, X = t => W * (t - first) / (last - first);
  if (begin && X(begin) > 40) o = `<rect y="${T}" width="${(X(begin) - 3).toFixed(1)}" height="${B - T}" fill="var(--panel)" fill-opacity=".6"/>${X(begin) > 160 ? `<text x="${(X(begin) / 2).toFixed(1)}" y="${(B + T) / 2 + 4}" text-anchor="middle">No log from this time</text>` : ""}` + o;
  for (const l of L.lines) if (l.id === 70001 && l.attr?.pid) o += `<path d="M${X(l.t).toFixed(1)} 0V${B}" stroke="var(--ok)" stroke-width="1.5" stroke-dasharray="2 2"><title>The server started</title></path>`;
  if (L.lines.length) o += `<path d="M0 ${T}H${W}" stroke="var(--grid)"/><text class="log-most" x="0" y="${T - 5}">${num(most)} lines</text>`;
  const long = last - first > 72e6;
  for (const t of timeMarks(first, last, W > 560 ? 8 : 3)) o += `<text x="${Math.max(18, Math.min(W - 18, X(t))).toFixed(1)}" y="${H - 4}" text-anchor="middle">${long ? new Date(t).toLocaleString("en-GB", { weekday: "short", ...L.frame > 2000 ? {} : { hour: "2-digit", minute: "2-digit" } }) : clock(t, "")}</text>`;
  if (L.to) o += `<rect x="${(W * (L.from - first) / (last - first)).toFixed(1)}" y="0" width="${Math.max(2, W * (L.to - L.from) / (last - first)).toFixed(1)}" height="${B}" fill="var(--ink)" fill-opacity=".06" stroke="var(--muted)" stroke-dasharray="3 3"/>`;
  svg.innerHTML = o + '<rect class="q-pull" y="0" fill="var(--ink)" fill-opacity=".08" visibility="hidden"/>';
  box.l = { W, B, n, bins, first, step, sum, time: x => first + (last - first) * Math.max(0, Math.min(W, x)) / W };
}
function overBars(box, x) {
  const tip = $(".tip", box), l = box.l, i = x == null || !l ? -1 : Math.floor(x / l.W * l.n), b = l?.bins[i];
  tip.hidden = !b || !l.sum(b);
  if (tip.hidden) return;
  tip.innerHTML = `<b>${clock(l.first + i * l.step, l.step < 60000 ? "live" : "")}</b>${[["failed", "Errors", "log-bad"], ["warned", "Warnings", "log-warn"], ["slow", "Slow queries", "log-slow"], ["other", "All else", "log-calm"]].filter(k => b[k[0]]).map(([k, t, c]) => `<div><span><i class="${c}"></i>${t}</span><span>${num(b[k])}</span></div>`).join("")}`;
  const px = (i + .5) * l.W / l.n; tip.style.left = Math.max(0, px + 14 + tip.offsetWidth > box.clientWidth ? px - 14 - tip.offsetWidth : px + 14) + "px";
}
let drag = null;
document.addEventListener("pointermove", e => {
  const box = $("[data-loglines]"); if (!box) return;
  const left = $("svg", box).getBoundingClientRect().left, x = e.clientX - left;
  if (!drag) return overBars(box, box.contains(e.target) ? x : null);
  const a = Math.max(0, Math.min(drag.x, x)), b = Math.min(box.l.W, Math.max(drag.x, x)), r = $(".q-pull", box);
  Object.assign(drag, { a, b, far: drag.far || b - a > 5 });
  if (drag.far) { r.setAttribute("visibility", "visible"); r.setAttribute("x", a); r.setAttribute("width", b - a); r.setAttribute("height", box.l.B); overBars(box) }
});
document.addEventListener("pointerdown", e => { const box = e.target.closest?.("[data-loglines]"); if (box?.l && !e.button && e.pointerType !== "touch") { drag = { x: e.clientX - $("svg", box).getBoundingClientRect().left }; e.preventDefault() } });
document.addEventListener("pointerup", () => { const d = drag, box = $("[data-loglines]"); drag = null; if (!d || !box) return; if (d.far) [L.from, L.to] = [box.l.time(d.a), box.l.time(d.b)]; else L.from = L.to = 0; L.most = 100; renew() });
document.addEventListener("input", e => { if (e.target.id === "lfold") { L.fold = e.target.checked; renew() } if (e.target.id === "ltext") { L.text = e.target.value; L.most = 100; renew() } });
addEventListener("resize", () => drawBars());

const part = () => (L.same ? `<button type="button" class="small q-chip" data-act="lsame" aria-label="Show all lines again">Only one message${sign("close")}</button> ` : "") + partOfTime();
const partOfTime = () => L.to ? `<button type="button" class="small q-chip" data-act="ltime" aria-label="Show the whole time again">${clock(L.from, "live")} to ${clock(L.to, "live")}${sign("close")}</button>${sameTime(L.from, L.to, "logs")}` : "";
/** The newest lines go into the list at once while its top is in view and nobody is reading a line. Otherwise a button brings them. */
const atRest = () => scrollY < 300 && !openLine() && !$("#lrows")?.contains(document.activeElement);
const news = () => { const n = fresh(); return n ? `<button type="button" class="main" data-act="lnew">${many(n, "new line")}</button>` : "" };
const liveText = () => `<i></i>${L.to ? "Paused" : "Live"}`;
const KEEPS = { frame: "60", text: "", kind: "", area: "", same: "", is: "", from: 0, to: 0 };
let written = "";
function readAddress() {
  if (location.hash === written) return;
  const p = new URLSearchParams(location.hash.split("/?")[1] || "");
  for (const [k, v] of Object.entries(KEEPS)) { const x = p.get(k); L[k] = x === null ? v : typeof v === "number" ? +x || 0 : x }
  if (!FRAMES[L.frame]) L.frame = "60";
  // a time that another page asks for may be longer ago than the last hour
  if (L.to) L.frame = Object.keys(FRAMES).find(k => k >= +L.frame && Date.now() - k * 60000 <= L.from) || "10080";
  if (!KINDS[L.kind]) L.kind = ""; written = location.hash;
}
function writeAddress() {
  if (where() !== "logs") return;
  const p = new URLSearchParams(Object.entries(KEEPS).filter(([k, v]) => L[k] !== v).map(([k]) => [k, typeof L[k] === "number" ? Math.round(L[k]) : L[k]])).toString();
  history.replaceState(null, "", written = `#logs${p ? `/?${p}` : ""}`);
}
function renew() { writeAddress(); const e = document.activeElement, d = e?.dataset || {}, box = $("[data-loglines]"); if (box) overBars(box); put("lnews", news()); const b = $("[data-act=llive]"); if (b) { b.innerHTML = liveText(); b.setAttribute("aria-pressed", L.live && !L.to) } putAll(); if (d.act && !e.isConnected) $(`[data-act="${d.act}"][data-arg="${CSS.escape(d.arg || "")}"]`)?.focus({ preventScroll: true }) }
function putAll() { put("lkinds", kinds()); put("lpart", part()); put("lset", filtersSet()); put("lrows", rows()); drawBars() }
function page() {
  setTimeout(drawBars);
  return head("Logs", "What the server said, what failed and what was slow. Never with values of documents or queries.", `<button type="button" class="q-live" data-act="llive" aria-pressed="${L.live && !L.to}">${liveText()}</button>${btn("logs", sign("download") + "Download")}`)
    + `<div class="m-band log-tools">${searchBox("ltext", "Search in all of it", L.text)}${frames()}<span id="lpart" class="row">${part()}</span><label class="check"><input type="checkbox" id="lfold" ${L.fold ? "checked" : ""}>Join repeated errors</label><div id="lset">${filtersSet()}</div></div>`
    + (L.files ? "" : alert("<b>This server keeps no log files,</b> so these are only its last 1,024 messages, without errors of commands and slow queries. Start it with --logDir to have them.", "info"))
    + (L.wrong ? alert(esc(L.wrong)) : `<section class="log-page"><div class="log-bars" data-loglines><svg role="img" aria-label="How many lines there were at each time"></svg><div class="tip" hidden></div></div><div class="log-body"><div id="lkinds" class="log-side">${kinds()}</div><div class="log-main"><div id="lnews">${news()}</div><div class="log-heads" aria-hidden="true"><span>Time</span><span>Level</span><span>Part</span><span>Message</span><span>Took</span></div><div id="lrows" class="log-rows">${rows()}</div></div></div></section>`);
}
const redraw = () => { L.most = 100; draw(); drawBars() };
V.logs = {
  load: async () => { await Promise.all([loadLogs(), D.slow.length ? null : may(loadSlow())]) },
  html: page, cls: "wide",
  tick: n => L.live && !L.to && !drag && n % 3 === 0 ? [follow()] : [],
  show: () => { if (L.live && !L.to && !drag) { if (atRest()) L.seen = count; renew() } },
};
Object.assign(ACT, {
  lframe: a => { Object.assign(L, { frame: a, from: 0, to: 0, most: 100 }); writeAddress(); return again() },
  lkind: a => { L.kind = L.kind === a ? "" : a; L.most = 100; renew(); $(`[data-act=lkind][data-arg="${a}"]`)?.focus({ preventScroll: true }) },
  larea: a => { L.area = L.area === a ? "" : a; L.most = 100; renew(); $(`[data-act=larea][data-arg="${CSS.escape(a)}"]`)?.focus({ preventScroll: true }) },
  lopen: a => { const l = L.lines.find(l => l.n === +a); if (!l) return; if (openLine() === l && rowOf(l) === document.activeElement) closeSide(); else showLine(l); renew(); if (side.hidden) rowOf(l)?.focus({ preventScroll: true }) },
  lstep: by => step(+by),
  lis: a => { const [k, v] = JSON.parse(a), had = rules().some(r => r[0] === k && r[1] === "is" && r[2] === v); setRules([...rules().filter(r => r[0] !== k || r[1] !== "is"), ...had ? [] : [[k, "is", v]]]); renew(); $(`[data-act=lis][data-arg="${CSS.escape(a)}"]`)?.focus({ preventScroll: true }) },
  /** From the panel: a filter on a field. The same again takes it away, and another one on the same field takes its place. */
  lrule: a => {
    const [k, how, v] = JSON.parse(a), same = r => r[0] === k && r[1] === how && r[2] === v, had = rules().some(same);
    setRules(had ? rules().filter(r => !same(r)) : [...rules().filter(r => r[0] !== k || how === "not" && r[1] === "not"), [k, how, v]]);
    renew(); if (openLine()) put("log-one", lineSide()); $(`[data-act=lrule][data-arg="${CSS.escape(a)}"]`)?.focus({ preventScroll: true });
    say(had ? "Filter removed." : `${many(shown().length, "line")} left.`);
  },
  lturn: i => { const to = { is: "not", not: "is", least: "under", under: "least" }; setRules(rules().map((r, n) => n === +i ? [r[0], to[r[1]], r[2]] : r)); renew() },
  ldrop: i => { setRules(rules().filter((_, n) => n !== +i)); renew() },
  lnone: () => { setRules([]); renew() },
  laround: a => { const l = L.lines.find(l => l.n === +a); if (!l) return; Object.assign(L, { text: "", kind: "", area: "", same: "", is: "", from: l.t - 30000, to: l.t + 30000, most: 100 }); $("#ltext").value = ""; if (innerWidth <= 1080) closeSide(); showAround(l) },
  lnew: () => { L.seen = count; renew(); scrollTo(0, 0); $("[data-act=lopen]")?.focus({ preventScroll: true }) },
  lsame: a => { L.same = L.lines.find(l => l.n === +a)?.key || ""; L.most = 100; if (innerWidth <= 760) closeSide(); renew() },
  lmore: () => { L.most += 200; renew() },
  ltime: () => { L.from = L.to = 0; renew() },
  lclear: () => { Object.assign(L, { text: "", kind: "", area: "", from: 0, to: 0, same: "", is: "" }); writeAddress(); redraw() },
  llive: () => { if (L.to) { L.from = L.to = 0; L.live = true } else L.live = !L.live; renew(); if (L.live) return again() },
  logs: () => {
    const local = ms => { const d = new Date(ms); return new Date(ms - d.getTimezoneOffset() * 60000).toISOString().slice(0, 16) }, now = Date.now(), from = L.to ? L.from : now - L.frame * 60000, to = L.to || now;
    ask("Download the log of a time frame", `<p>Errors, crashes and slow queries, in one file to send to whoever helps you.</p><div class="fields"><label>From<input type="datetime-local" name="from" value="${local(from)}" required></label><label>To<input type="datetime-local" name="to" value="${local(to + 60000)}" required></label></div><p class="help">In this computer's time. The file has names of collections, fields, users and programs, and addresses of clients, but no values of documents or queries.</p>`, "Download", async f => {
      const from = new Date(f.get("from")), r = await linesOf(from, new Date(f.get("to")));
      saveAs(await r.blob(), `kalkidb-logs-${from.toISOString().slice(0, 19).replaceAll(":", "-")}Z.log`);
    });
  },
});
})();

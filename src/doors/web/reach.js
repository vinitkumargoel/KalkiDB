"use strict";
// Who can reach what: the page Users › Who can reach what, and the part of a form that says what comes of it before it is saved. Only the names below are for other scripts.

const { DOES, reachIn, reachTable, sumBox, startSum } = (() => {
/** What one can do in a place, and the actions of the server that it takes. */
const DOES = [["Read", ["find"]], ["Write", ["insert", "update", "remove"]], ["Manage", ["createIndex", "dropCollection"]], ["Users", ["createUser", "grantRole"]]];
const R = { db: "", coll: "", find: "", can: "", users: [], roles: new Map(), shy: null };

// ---- what privileges come to ----
const covers = (p, db) => p.resource.anyResource || p.resource.db != null && (p.resource.db === "" || p.resource.db === db);
const ordinary = c => c && !/^system\./.test(c);
/** For each of DOES: "all", "some" (some of its collections, or some of its actions) or "". Without `coll`, of the whole database. */
function reachIn(privileges, db, coll = "") {
  const mine = privileges.filter(p => covers(p, db)), here = mine.filter(p => p.resource.anyResource || p.resource.collection === "" || coll && p.resource.collection === coll);
  const has = (all, a) => all.some(p => p.actions.includes(a));
  return DOES.map(([name, needs]) => name === "Users" && coll ? "" : needs.every(a => has(here, a)) ? "all" : needs.some(a => has(here, a) || !coll && mine.some(p => ordinary(p.resource.collection) && p.actions.includes(a))) ? "some" : "");
}
/** The collections that alone are reached, for a cell that says "some". */
const onlyIn = (privileges, db) => [...new Set(privileges.filter(p => covers(p, db) && ordinary(p.resource.collection)).map(p => p.resource.collection))];
const CELL = { all: `<span class="ok">${icon("ok")}<span class="hidden">Yes</span></span>`, some: '<span class="c-some">Some</span>', ask: '<span class="c-some">Asks</span>', "": '<span class="help" aria-label="No">–</span>' };
/** The table in the panel of a user: each database, and what can be done there. */
const reachTable = (privileges, dbs) => table(["Database", ...DOES.map(d => d[0])], dbs.map(d => `<tr><td>${btn("reachof", sign("databases") + `<b>${esc(d)}</b>`, "link named", d)}</td>${reachIn(privileges, d).map(k => `<td>${CELL[k]}</td>`).join("")}</tr>`), "", "wideonly a-matrix");

// ---- the page ----
const keyOfRole = r => `${r.db}.${r.role}`;
const inParts = (all, n) => all.length ? [all.slice(0, n), ...inParts(all.slice(n), n)] : [];
async function load() {
  await Promise.all([V.users.load(), may(loadNames()), ME.auth && may(V["api-keys"].load()), ME.auth && may(V.agents.load())]);
  const names = D.users.map(u => ({ user: u.user, db: u.db })), roles = [...new Map(D.users.flatMap(u => u.roles).map(r => [keyOfRole(r), { role: r.role, db: r.db }])).values()];
  R.shy = null;
  try {
    const [users, known] = await Promise.all([
      Promise.all(inParts(names, 200).map(some => look("admin", { usersInfo: some, showPrivileges: true }))),
      Promise.all(inParts(roles, 200).map(some => look("admin", { rolesInfo: some, showPrivileges: true, showBuiltinRoles: true })))]);
    R.users = users.flatMap(r => r.users); R.roles = new Map(known.flatMap(r => r.roles).map(r => [keyOfRole(r), r.inheritedPrivileges || r.privileges || []]));
  } catch (e) { if (e.code !== 13) throw e; R.shy = e }
  const all = own();
  if (!all.includes(R.db)) { R.db = all[0] || ""; R.coll = "" }
  if (R.db) await may(loadColls(R.db));
}
const own = () => D.dbs.filter(d => !HIDDEN.has(d));
const ENDED = x => x.stopped ? "Paused" : x.expires && x.expires <= Date.now() ? "Expired" : "";
const inPlace = a => a.db === R.db && (a.coll == null || !R.coll || a.coll === R.coll);
/** What a key or an agent may do here. `of`: what one line of its access allows, as for DOES. */
function ofAccess(access, of) {
  const all = access.filter(inPlace), rank = ["", "ask", "some", "all"];
  return DOES.map((_, i) => all.reduce((best, a) => { const k = of(a)[i], now = k === "all" && a.coll != null && !R.coll ? "some" : k; return rank.indexOf(now) > rank.indexOf(best) ? now : best }, ""));
}
const KEY_DOES = { read: ["all", "", "", ""], write: ["all", "all", "", ""], manage: ["all", "all", "all", ""] };
const AGENT_KIND = (may, kinds) => { const m = kinds.map(k => may?.[k] || "off"); return m.every(x => x === "allow") ? "all" : m.includes("allow") ? "some" : m.includes("ask") ? "ask" : "" };
const agentCan = a => ["all", AGENT_KIND(a.may, ["insert", "update", "delete"]), AGENT_KIND(a.may, ["create", "drop"]), ""];
const WEIGHT = { all: 3, some: 2, ask: 1, "": 0 };
/** Everyone and everything that reaches the chosen place, the strongest first. */
function everyone() {
  const users = R.users.map(u => {
    const privileges = u.inheritedPrivileges || [], through = u.roles.filter(r => reachIn(R.roles.get(keyOfRole(r)) || [], R.db, R.coll).some(Boolean));
    return { kind: "User", name: u.user, sub: u.db === "admin" ? "User" : u.db === "$external" ? "User, from outside" : `User of ${u.db}`, pic: face(u.user), act: "user", arg: D.users.findIndex(x => x.user === u.user && x.db === u.db), can: reachIn(privileges, R.db, R.coll), only: R.coll ? [] : onlyIn(privileges, R.db),
      through: through.map(r => r.db === "admin" || r.db === R.db ? r.role : `${r.role} on ${r.db}`) };
  });
  const keys = (D.keys || []).map(k => ({ kind: "API key", name: k.label, sub: "API key", ended: ENDED(k), pic: `<i class="a-pic" aria-hidden="true">${sign("api-keys")}</i>`, act: "apikey", arg: k.id, can: ofAccess(k.access, a => KEY_DOES[a.level] || KEY_DOES.read), only: R.coll ? [] : k.access.filter(inPlace).map(a => a.coll).filter(Boolean), through: [] }));
  const agents = (D.agents || []).map(a => ({ kind: "Agent", name: a.label, sub: "Agent", ended: ENDED(a), pic: `<i class="a-pic" aria-hidden="true">${sign("agents")}</i>`, act: "agent", arg: a.id, can: ofAccess(a.access, agentCan), only: R.coll ? [] : a.access.filter(inPlace).map(x => x.coll).filter(Boolean), through: [] }));
  const sum = x => x.can.reduce((n, k, i) => n + WEIGHT[k] * [1, 4, 16, 64][i], 0);
  return [...users, ...keys, ...agents].map(x => ({ ...x, sum: sum(x) })).sort((a, b) => b.sum - a.sum || a.name.localeCompare(b.name));
}
const CAN = { "": "All", 0: "Can read", 1: "Can write", 2: "Can manage" };
const placeNow = () => R.coll ? `${R.db}.${R.coll}` : R.db;
function rows() {
  const q = R.find.toLowerCase(), here = everyone().filter(x => x.sum), all = here.filter(x => (R.can === "" || x.can[+R.can]) && (!q || `${x.name} ${x.kind} ${x.through.join(" ")}`.toLowerCase().includes(q)));
  return table(["Who", ...shownDoes().map(d => d[0]), "Through"], all.map(x => `<tr data-act="${x.act}" data-arg="${esc(x.arg)}" tabindex="0" class="${x.ended ? "c-off" : ""}"><td><span class="a-who">${x.pic}<span><b>${esc(plain(x.name))}</b><span class="help">${esc(x.sub)}${x.ended ? ` · ${x.ended}` : ""}</span></span></span></td>${x.can.slice(0, shownDoes().length).map(k => `<td class="c-can">${CELL[k]}</td>`).join("")}<td>${x.through.length ? `<span class="c-through">${x.through.map(r => `<span class="tag mono">${esc(r)}</span>`).join("")}</span>` : '<span class="help">Its own access</span>'}${x.only.length && x.can.includes("some") ? `<span class="help c-only">Only in ${esc(x.only.slice(0, 3).join(", "))}${x.only.length > 3 ? ` and ${num(x.only.length - 3)} more` : ""}</span>` : ""}</td></tr>`), here.length ? "Nobody fits this." : "Nobody can reach it.", "c-reach")
    + `<div class="foot"><span>${many(R.users.length + (D.keys || []).length + (D.agents || []).length - here.length, "other")} can't reach ${esc(placeNow())}.${here.some(x => x.can.includes("ask")) ? " “Asks” means that an agent needs approval for each change." : ""}</span></div>`;
}
/** Users belong to a database, not to one of its collections. */
const shownDoes = () => R.coll ? DOES.slice(0, 3) : DOES;
const count = i => num(everyone().filter(x => x.can[i]).length);
const numbers = () => numberRow([["Can read", count(0), "users, keys and agents"], ["Can write", count(1), "add, change or delete"], ["Can manage", count(2), "indexes and collections"]]);
const pick = (id, label, all, now) => `<label class="c-pick"><span>${label}</span><select id="${id}">${all.map(([v, t]) => `<option value="${esc(v)}" ${v === now ? "selected" : ""}>${esc(t)}</option>`).join("")}</select></label>`;
const colls = () => (D.colls[R.db] || []).filter(c => !c.name.startsWith("system.")).map(c => c.name);
function page() {
  const top = head("Who can reach what", "Choose a database to see everyone and everything that can get at it.") + roleTabs("reach");
  if (R.shy) return top + alert("Your user may not see what others may do. A user with the role root can.", "info");
  if (!R.db) return top + empty("databases", "No databases yet", "Once there is data, this page says who can get at it.");
  return top + (ME.auth ? "" : alert("<b>This server doesn't ask for a sign-in,</b> so everyone who connects can do everything, whatever stands here.", "warn"))
    + `<section class="c-where">${pick("reachdb", "Database", own().map(d => [d, d]), R.db)}${pick("reachcoll", "Collection", [["", "All collections"], ...colls().map(c => [c, c])], R.coll)}</section><div id="reachnums">${numbers()}</div>
<section><div class="toolbar">${searchBox("reachq", "Find a user, key, agent or role", R.find)}<div class="seg end" role="group" aria-label="What they can do">${Object.entries(CAN).sort(([a], [b]) => a < b ? -1 : 1).map(([k, t]) => `<button type="button" data-act="reachcan" data-arg="${k}" aria-pressed="${R.can === k}">${t}</button>`).join("")}</div></div><div id="reach">${rows()}</div></section>`;
}
V.reach = { under: "users", load, html: page };
Object.assign(ACT, {
  reachcan: k => { R.can = k; draw(); $(`[data-act=reachcan][data-arg="${k}"]`)?.focus() },
  reachof: db => { R.db = db; R.coll = ""; closeSide(); if (where() === "reach") return again(); location.hash = "reach" },
});
document.addEventListener("input", e => { if (e.target.id === "reachq") { R.find = e.target.value; put("reach", rows()) } });
document.addEventListener("change", async e => {
  if (e.target.id === "reachdb") { R.db = e.target.value; R.coll = ""; await may(loadColls(R.db)); draw(); $("#reachdb")?.focus() }
  if (e.target.id === "reachcoll") { R.coll = e.target.value; draw(); $("#reachcoll")?.focus() }
});

// ---- what comes of a form, before it is saved ----
const sumBox = `<section class="c-sum" aria-live="polite"></section>`;
let sum = null;
/** A place that is named twice is one line. */
const gather = all => { const o = new Map(); for (const [p, w] of all || []) o.set(p, [...new Set([...o.has(p) ? [o.get(p)] : [], w])].join(", ")); return o };
/** What the form says now, as [place, what may be done]; compared with what was there before. */
function drawSum() {
  const box = $(".c-sum", dlg);
  if (!box || !sum) return;
  let now = null;
  try { now = sum.read(new FormData($("form", dlg)), $("form", dlg)) } catch { /* the form isn't filled in yet, and says so when it is sent */ }
  const line = (k, place, what) => `<li class="${k}"><i aria-hidden="true">${{ plus: "+", minus: "−", same: "" }[k]}</i><span>${{ plus: '<span class="hidden">Added: </span>', minus: '<span class="hidden">Taken away: </span>', same: "" }[k]}<b>${esc(place)}</b> ${esc(what)}</span></li>`;
  const was = gather(sum.before), is = gather(now);
  const lines = !now ? [] : sum.before ? [...[...was].filter(([p, w]) => is.get(p) !== w).map(([p, w]) => line("minus", p, w)), ...[...is].filter(([p, w]) => was.get(p) !== w).map(([p, w]) => line("plus", p, w))] : [...is].map(([p, w]) => line("same", p, w));
  const notes = now ? sum.notes?.(now) || [] : [];
  box.classList.toggle("none", !lines.length);
  const html = `<h3>${sum.before ? "What changes" : sum.title}</h3>${lines.length ? `<ul>${lines.join("")}</ul>` : `<p class="help">${now && sum.before ? "Nothing yet." : sum.none}</p>`}${notes.map(n => `<p class="c-note">${icon("warn")}<span>${esc(n)}</span></p>`).join("")}`;
  if (box.innerHTML !== html) box.innerHTML = html;
}
/** Starts it for the form that has just opened. `before`: the same lines as it opens, or nothing for a new one. `read`: the lines of a form. */
function startSum(o) { sum = { title: "What this allows", none: "Nothing yet.", ...o }; drawSum() }
for (const k of ["input", "change"]) dlg.addEventListener(k, drawSum);
dlg.addEventListener("click", e => { if (e.target.closest("button")) setTimeout(drawSum) });
dlg.addEventListener("close", () => { if (!dlg.open) sum = null });
return { DOES, reachIn, reachTable, sumBox, startSum };
})();

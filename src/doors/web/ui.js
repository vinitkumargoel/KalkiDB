"use strict";
// The pieces that every page is made of: helpers, icons, buttons, tables, cards, menus. DESIGN.md says when to use which. Loaded first; pages add
// themselves to V, what their buttons do to ACT, and what their forms do to FORMS.

/** Pages by address: { load, html, tick, show, crumbs }. */
const V = {};
/** What a button does: data-act names it, data-arg is its argument. */
const ACT = {};
/** What a form does: data-form names it. */
const FORMS = {};

const $ = (s, e = document) => e.querySelector(s), $$ = (s, e = document) => [...e.querySelectorAll(s)];
const esc = s => String(s).replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);

// ---- numbers and words ----
const num = (n, d = 0) => Number(n).toLocaleString("en", { maximumFractionDigits: d, minimumFractionDigits: d });
const size = b => (b = Number(b), b < 1e3 ? num(b) + " B" : b < 1e6 ? num(b / 1e3) + " KB" : b < 1e9 ? num(b / 1e6, b < 1e7 ? 1 : 0) + " MB" : num(b / 1e9, 1) + " GB");
const short = n => n < 1e3 ? num(n) : n < 1e6 ? num(n / 1e3) + "K" : num(n / 1e6, 1) + "M";
const per = n => num(n, n && n < 10 ? 1 : 0);
const many = (n, w) => `${num(n)} ${Number(n) === 1 ? w : /[^aeiou]y$/.test(w) ? w.slice(0, -1) + "ies" : w + "s"}`;
const span = s => s < 60 ? many(Math.round(s), "second") : s < 3600 ? many(Math.floor(s / 60), "minute") : s < 86400 ? many(Math.floor(s / 3600), "hour") : many(Math.floor(s / 86400), "day");
const since = t => { const s = Math.max(0, (Date.now() - t) / 1000); return s < 2 ? "just now" : span(s) + " ago" };
const ICON = { ok: '<path d="M2.5 8.5l3.5 3.5 7.5-8"/>', warn: '<path d="M8 2L1.5 13.5h13zM8 6.5v3.3M8 11.8v.1"/>', bad: '<circle cx="8" cy="8" r="6.3"/><path d="M5.8 5.8l4.4 4.4M10.2 5.8l-4.4 4.4"/>', info: '<circle cx="8" cy="8" r="6.3"/><path d="M8 7.3v3.7M8 5v.1"/>' };
const icon = k => `<svg class="i" viewBox="0 0 16 16" aria-hidden="true">${ICON[k]}</svg>`;
const state = (k, t) => `<span class="${k}">${icon(k)}${t}</span>`;
const alert = (t, k = "bad") => `<div class="say ${k}">${icon(k)}<div>${t}</div></div>`;

// ---- pieces of a page ----
const btn = (act, text, cls = "", arg = "") => `<button type="button" class="${cls}" data-act="${act}" data-arg="${esc(arg)}">${text}</button>`;
/** A table. A head is text, ">text" for numbers, or what sortHead() gives. */
const table = (heads, rows, empty = "Nothing here.", cls = "") => `<div class="scroll ${cls}" tabindex="0"><table><thead><tr>${heads.map(h => h.startsWith("<th") ? h : h[0] === ">" ? `<th class="n">${h.slice(1)}</th>` : `<th>${h}</th>`).join("")}</tr></thead><tbody>${rows.join("") || `<tr><td colspan="${heads.length}" class="help">${empty}</td></tr>`}</tbody></table></div>`;
/** The head of a column that sorts. `way`: 1 up, -1 down, 0 when another column does. Its button calls `act` with `by`. */
const sortHead = (text, act, by, way = 0, n = false) => `<th class="sorts ${n ? "n" : ""}" aria-sort="${way ? way > 0 ? "ascending" : "descending" : "none"}">${btn(act, text + sign(way > 0 ? "up" : "down"), "", by)}</th>`;
/** A text as one word for a shell, whatever is in it. What a terminal would take for a key has to be spelled out: quotes don't help against that. There a
 *  quote is spelled out too: a shell that doesn't know $'..' takes this for plain quotes, which then end only at the end. */
const sh = s => /[\0-\x1f\x7f-\x9f]/.test(s) ? `$'${s.replaceAll("\\", "\\\\").replace(/[\0-\x1f'\x7f-\x9f]/g, c => [...new TextEncoder().encode(c)].map(b => "\\x" + b.toString(16).padStart(2, "0")).join(""))}'` : `'${s.replaceAll("'", "'\\''")}'`;
const copy = t => `<div class="copy"><code>${esc(t)}</code>${btn("copy", "Copy", "small", t)}</div>`;
/** Code or a command with its title over it, a file name or a program, and a button that copies it. `html`: the same in colours, as paint() gives. */
const codeBox = (title, text, html = esc(text)) => `<div class="code"><div><span>${title}</span>${btn("copy", sign("copy") + "Copy", "small", text)}</div><pre tabindex="0">${html}</pre></div>`;
/** What stands where a page or a part of it will be, until the server has answered. */
const soon = () => '<div class="soon" aria-hidden="true"><i></i><i></i><i></i></div>';
const head = (t, sub, right = "") => `<div class="head"><div><h1>${t}</h1>${sub ? `<p>${sub}</p>` : ""}</div><div class="row">${right}</div></div>`;
const facts = all => `<dl>${all.filter(Boolean).map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join("")}</dl>`;
/** A bar gets its width in finish(), because the server lets no style attributes through. */
const bar = share => `<span class="bar ${share > 0 ? "" : "zero"}" data-width="${Math.max(0, Math.min(100, share))}"></span>`;
const finish = e => { $$("[data-width]", e).forEach(b => b.style.width = b.dataset.width + "%"); $$(".chart", e).forEach(chart); $$("[data-panes]", e).forEach(p => setPane(p)); $$(".scroll table", e).forEach(t => { const names = $$("th", t).map(h => h.textContent.trim()); $$("tbody tr", t).forEach(r => [...r.cells].forEach((c, i) => { if (c.colSpan === 1) c.dataset.name = names[i] })) }); $$(".tabs", e).forEach(t => { const on = $("[aria-selected=true]", t); if (on) t.scrollLeft = on.offsetLeft - t.offsetLeft - 40 }) };
/** What was in focus before its part of the page was drawn anew is in focus again: found by its id, its address, or what it does. */
const focusKey = e => e.id ? `#${CSS.escape(e.id)}` : e.dataset.act ? `[data-act="${CSS.escape(e.dataset.act)}"][data-arg="${CSS.escape(e.dataset.arg ?? "")}"]` : e.getAttribute("href") ? `[href="${CSS.escape(e.getAttribute("href"))}"]` : "";
const put = (id, html) => {
  const e = $("#" + id);
  if (!e || e.last === html) return;
  const now = document.activeElement, key = now !== e && e.contains(now) && focusKey(now);
  e.innerHTML = e.last = html; finish(e);
  if (key) $(key, e)?.focus({ preventScroll: true });
};

// ---- icons ----
const SIGNS = {
  overview: '<rect x="3" y="3" width="7.5" height="9" rx="1.5"/><rect x="13.5" y="3" width="7.5" height="5" rx="1.5"/><rect x="13.5" y="12" width="7.5" height="9" rx="1.5"/><rect x="3" y="16" width="7.5" height="5" rx="1.5"/>',
  metrics: '<path d="M3 3v16a2 2 0 0 0 2 2h16"/><path d="M7 15l4-5 3.5 3L20 7"/>',
  databases: '<ellipse cx="12" cy="5.5" rx="8" ry="2.8"/><path d="M4 5.5v13c0 1.5 3.6 2.8 8 2.8s8-1.3 8-2.8v-13"/><path d="M4 12c0 1.5 3.6 2.8 8 2.8s8-1.3 8-2.8"/>',
  collections: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9.5h18M9 9.5V20"/>',
  buckets: '<path d="M4 7l1.8 12.2a2 2 0 0 0 2 1.8h8.4a2 2 0 0 0 2-1.8L20 7"/><ellipse cx="12" cy="6" rx="8" ry="3"/>',
  files: '<path d="M3 7a2 2 0 0 1 2-2h4l2.5 3H19a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
  "slow-queries": '<circle cx="12" cy="13" r="8"/><path d="M12 9v4l2.5 2M9.5 2h5"/>',
  connections: '<path d="M9 7V3M15 7V3M6.5 7h11v4a5.5 5.5 0 0 1-11 0zM12 16.5V21"/>',
  users: '<circle cx="9" cy="8" r="3.5"/><path d="M2.5 20c0-3.6 2.9-6 6.5-6s6.5 2.4 6.5 6M16 4.8a3.5 3.5 0 0 1 0 6.4M18.5 14.5c1.9.9 3 2.9 3 5.5"/>',
  agents: '<rect x="4" y="8" width="16" height="12" rx="2.5"/><path d="M12 8V4M9 13v2M15 13v2M2 13v3M22 13v3"/>',
  "api-keys": '<circle cx="8" cy="15.5" r="4.5"/><path d="M11.2 12.3L20 3.5M16.5 7l3 3"/>',
  replication: '<rect x="8.5" y="3" width="7" height="5.5" rx="1.5"/><rect x="2.5" y="15.5" width="7" height="5.5" rx="1.5"/><rect x="14.5" y="15.5" width="7" height="5.5" rx="1.5"/><path d="M12 8.5V12M6 15.5V12h12v3.5"/>',
  server: '<rect x="3" y="4" width="18" height="7" rx="2"/><rect x="3" y="13" width="18" height="7" rx="2"/><path d="M7 7.5v.01M7 16.5v.01M11 7.5h6M11 16.5h6"/>',
  search: '<circle cx="11" cy="11" r="7"/><path d="M20.5 20.5L16 16"/>', sun: '<circle cx="12" cy="12" r="4"/><path d="M12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.3 5.3l1.4 1.4M17.3 17.3l1.4 1.4M18.7 5.3l-1.4 1.4M6.7 17.3l-1.4 1.4"/>',
  moon: '<path d="M20 14.5A8.5 8.5 0 0 1 9.5 4a8.5 8.5 0 1 0 10.5 10.5z"/>', menu: '<path d="M4 6.5h16M4 12h16M4 17.5h16"/>', file: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5"/>',
  image: '<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="8.5" cy="9.5" r="1.5"/><path d="M21 16l-5-5L6 20"/>', out: '<path d="M15 4h3a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-3M10 16l-4-4 4-4M6 12h9"/>', next: '<path d="M9 6l6 6-6 6"/>', close: '<path d="M6 6l12 12M18 6L6 18"/>',
  console: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M7 9l3 3-3 3M12.5 15H17"/>',
  alerts: '<path d="M6 9.5a6 6 0 0 1 12 0c0 5.5 2 7 2 7H4s2-1.5 2-7M10 20a2.2 2.2 0 0 0 4 0"/>',
  changes: '<path d="M3.5 12a8.5 8.5 0 1 1 2.6 6.1M3 21v-4.5h4.5M12 8v4l3 2"/>',
  logs: '<path d="M4 5h16M4 10h10M4 15h16M4 20h7"/>', down: '<path d="M6 9l6 6 6-6"/>', up: '<path d="M6 15l6-6 6 6"/>', both: '<path d="M8 9.5l4-4 4 4M8 14.5l4 4 4-4"/>', more: '<path d="M5 12v.01M12 12v.01M19 12v.01" stroke-width="2.6"/>', plus: '<path d="M12 5v14M5 12h14"/>',
  tick: '<path d="M5 12.5l4.5 4.5L19 7.5"/>', copy: '<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15H4.5A1.5 1.5 0 0 1 3 13.5v-9A1.5 1.5 0 0 1 4.5 3h9A1.5 1.5 0 0 1 15 4.5V5"/>', trash: '<path d="M4 7h16M9 7V4.5h6V7M6 7l1 12.5a1.5 1.5 0 0 0 1.5 1.5h7a1.5 1.5 0 0 0 1.5-1.5L18 7M10 11v6M14 11v6"/>',
  edit: '<path d="M4 20l1-4.5L16 4.5a2.1 2.1 0 0 1 3 3L8 18.5zM14 6.5l3 3"/>', download: '<path d="M12 4v11M7.5 11l4.5 4.5 4.5-4.5M4 20h16"/>', upload: '<path d="M12 16V5M7.5 9L12 4.5 16.5 9M4 20h16"/>', refresh: '<path d="M20 12a8 8 0 1 1-2.5-5.8M20 4v4.5h-4.5"/>', filter: '<path d="M4 6h16M7 12h10M10 18h4"/>',
  account: '<circle cx="12" cy="8" r="4"/><path d="M4.5 20.5c0-4 3.3-6.5 7.5-6.5s7.5 2.5 7.5 6.5"/>',
  backups: '<path d="M4 7.5V18a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7.5M3 4h18v3.5H3zM12 11v5.5M9.5 14l2.5 2.5 2.5-2.5"/>',
  panel: '<rect x="3" y="4" width="18" height="16" rx="2.5"/><path d="M9 4v16"/>', system: '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8.5 20h7M12 16v4"/>', link: '<path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/>', lock: '<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>',
  pause: '<path d="M8.5 5v14M15.5 5v14"/>', play: '<path d="M7 5l12 7-12 7z"/>', clock: '<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/>', shield: '<path d="M12 3l7.5 3v5.5c0 4.5-3 7.7-7.5 9.5-4.5-1.8-7.5-5-7.5-9.5V6z"/>', settings: '<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="17" r="2"/>', arrow: '<path d="M5 12h14M13 6l6 6-6 6"/>',
};
const sign = k => `<svg class="s" viewBox="0 0 24 24" aria-hidden="true">${SIGNS[k] || SIGNS.file}</svg>`;
/** A tile with one number. `line`: a small chart of it. */
const tile = (name, value, help = "", line = "") => `<div class="tile"><span>${name}</span><b>${value}</b><span>${help}</span>${line}</div>`;
const meter = share => `<span class="meter ${share >= 95 ? "full" : share >= 85 ? "much" : ""}">${bar(share)}</span>`;

/** A document as text, its names, words and numbers in colours. */
const paint = text => text.replace(/("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')(\s*:)?|([\w$]+)(\s*:)|(-?\b\d[\w.+-]*)|\b(true|false|null)\b|([^"'\w$-]+|[\w$]+|.)/gs, (_, s, sc, k, kc, n, w, rest) => s != null ? (sc ? `<span class="k">${esc(s)}</span>${sc}` : `<span class="t">${esc(s)}</span>`) : k != null ? `<span class="k">${esc(k)}</span>${kc}` : n != null ? `<span class="d">${esc(n)}</span>` : w != null ? `<span class="d">${w}</span>` : esc(rest));

// ---- more pieces ----
/** A button with only a sign. `name` is read out, and shown when the pointer rests on it. */
const signBtn = (act, k, name, arg = "", cls = "") => `<button type="button" class="only ${cls}" data-act="${act}" data-arg="${esc(arg)}" aria-label="${name}" data-tip="${name}">${sign(k)}</button>`;
/** A card. `right`: buttons beside its title; `foot`: a line under a divider. */
const card = (title, body, { help = "", right = "", foot = "", cls = "", id = "" } = {}) => `<section class="${cls}" ${id ? `id="${id}"` : ""}><div class="head"><div><h2>${title}</h2>${help ? `<p>${help}</p>` : ""}</div>${right ? `<div class="row">${right}</div>` : ""}</div>${body}${foot ? `<div class="foot">${foot}</div>` : ""}</section>`;
/** A word on a tint. `kind`: ok, warn, bad, info, or none for grey. state() is the same with a sign, for how something is. */
const badge = (text, kind = "") => `<span class="badge ${kind && "is-" + kind}">${text}</span>`;
/** One choice of a few that are all in view. `all`: key and name of each. */
const seg = (label, act, all, now) => `<div class="seg" role="group" aria-label="${label}">${Object.entries(all).map(([k, t]) => `<button type="button" data-act="${act}" data-arg="${k}" aria-pressed="${String(now) === k}">${t}</button>`).join("")}</div>`;
/** On or off. `more`: attributes for the box, as `data-change="act"` for one that works at once. */
const toggle = (name, on, text, help = "", more = "") => `<label class="switch"><span>${text}${help ? `<span class="help">${help}</span>` : ""}</span><input type="checkbox" role="switch" name="${name}" ${on ? "checked" : ""} ${more}></label>`;
/** One of some cards, each with a title and a line about it. They go in <div class="choices">. */
const choice = (name, value, title, help, on) => `<label class="choice"><input type="radio" name="${name}" value="${esc(value)}" ${on ? "checked" : ""}><span><b>${title}</b><span class="help">${help}</span></span></label>`;
/** A row of settings: what it is at the left, what changes it at the right. They go in <div class="settings-list">. */
const setting = (title, help, control) => `<div class="setting"><div><b>${title}</b>${help ? `<p class="help">${help}</p>` : ""}</div><div>${control}</div></div>`;
/** What is fine and what is not: { kind, title, help, right } of each. */
const checks = all => `<ul class="checks">${all.filter(Boolean).map(c => `<li><span class="${c.kind}">${icon(c.kind)}</span><div><b>${c.title}</b>${c.help ? `<p class="help">${c.help}</p>` : ""}</div>${c.right || ""}</li>`).join("")}</ul>`;
/** Parts of a whole in one bar, with their names under it: { name, value, text, color } of each, color 0 to 4. */
const split = all => { const sum = all.reduce((n, p) => n + Number(p.value), 0) || 1; return `<div class="split"><div>${all.map((p, i) => `<span class="c${p.color ?? i}" data-width="${100 * Number(p.value) / sum}"></span>`).join("")}</div><ul>${all.map((p, i) => `<li><i class="c${p.color ?? i}"></i>${p.name} <b>${p.text ?? num(p.value)}</b></li>`).join("")}</ul></div>` };
/** Where there is nothing yet: what goes here, and the button that makes the first one. */
const empty = (k, title, text, right = "") => `<div class="empty"><span class="mark">${sign(k)}</span><h2>${title}</h2><p class="help">${text}</p>${right ? `<div class="row">${right}</div>` : ""}</div>`;
const face = name => `<i class="face" aria-hidden="true">${esc((name?.[0] || "?").toUpperCase())}</i>`;
/** A field to search in what is on the page. Listen to it by its id. */
const searchBox = (id, hint, value = "") => `<label class="with">${sign("search")}<input id="${id}" type="search" placeholder="${hint}" aria-label="${hint}" value="${esc(value)}" autocomplete="off" spellcheck="false"></label>`;

// ---- dialogs, the side panel, messages ----
const dlg = $("#dlg"), side = $("#side");
let back = null, timer = 0;
dlg.addEventListener("close", () => { if (!dlg.open) { dlg.innerHTML = ""; dlg.className = "" } }); // it may hold a password
const say = t => { const e = $("#toast"); e.textContent = t; e.classList.add("on"); clearTimeout(timer); timer = setTimeout(() => e.classList.remove("on"), 5000) };
/** Asks in a dialog; `done` gets the form. `shape`: "sheet" for a long form, which stands at the right edge. `help`: a line under the title. */
function ask(title, body, yes, done, cls = "main", { shape = "", help = "" } = {}) {
  dlg.className = shape;
  dlg.innerHTML = `<form method="dialog"><div class="ask-top"><div><h2>${title}</h2>${help ? `<p class="help">${help}</p>` : ""}</div>${signBtn("cancel", "close", "Close")}</div><div class="ask-body">${body}<p class="err" role="alert" hidden></p></div><div class="end">${btn("cancel", "Cancel")}<button class="${cls}">${yes}</button></div></form>`;
  dlg.done = done; dlg.showModal(); ($("input,textarea,select", dlg) || $(cls === "danger" ? ".end [data-act=cancel]" : ".end button:last-child", dlg)).focus(); // so that Enter alone never destroys
}
const sure = (title, text, name, yes, done) => ask(title, `<p>${text}</p><label>Type <b>${esc(name)}</b> to confirm<input name="name" autocomplete="off"></label>`, yes, f => { if (f.get("name") !== name) throw Error(`That is not ${name}.`); return done() }, "danger");
/** The panel at the right. `cls`: a class of its own, `right`: buttons beside its title. */
function openSide(title, body, from, { cls = "", right = "" } = {}) { side.className = cls; back = document.activeElement; $(".on[data-act]")?.classList.remove("on"); from?.classList.add("on"); side.innerHTML = `<div class="head"><h2>${title}</h2><div class="row">${right}${signBtn("close", "close", "Close", "", "ghost")}</div></div>${body}`; side.hidden = false; side.scrollTop = 0; stillBehind(true); side.focus({ preventScroll: true }) }
/** On a phone the panel covers the page, which can't be reached meanwhile. */
const stillBehind = on => { const s = $(".shell"); if (s) s.inert = on && innerWidth <= 760 };
/** The first field of the panel that holds something other than at the start. What only searches doesn't count. */
const unsaved = () => side.hidden ? null : $$("input:not([type=search]),textarea", side).find(e => !e.readOnly && (/^(checkbox|radio)$/.test(e.type) ? e.checked !== e.defaultChecked : e.value !== e.defaultValue));
/** Closes the panel for a person, or leaves a form of the page that is not saved, then does `next`. What they have written there isn't lost without a word. */
function leaveSide(next) {
  const kept = next && !unsaved() && keptForm(), field = kept ? changedIn(kept)[0] : unsaved(), leave = () => { closeSide(); if (kept) kept.reset(); next?.(); if (document.activeElement === document.body) $("main")?.focus({ preventScroll: true }) };
  if (!field) return leave();
  field.focus(); // where one is again after "Cancel"
  ask("Throw your changes away?", "<p>What you changed here isn't saved yet.</p>", "Throw away", leave, "danger");
}
function closeSide() { if (!side.hidden) { side.hidden = true; stillBehind(false); $(".on[data-act]")?.classList.remove("on"); if (back?.isConnected) back.focus() } }
/** What the work of a dialog gives back when the dialog has to stay open, although nothing went wrong. */
const STAY = Symbol("stay");
/** Waits for something a form started, and says below its fields what went wrong. */
async function submit(form, work) {
  const button = $("button:not([type=button])", form), err = $(".err", form);
  button.disabled = true; err.hidden = true;
  try { return await work() !== STAY } catch (e) { err.textContent = e.message; err.hidden = false; err.scrollIntoView({ block: "nearest" }) } finally { button.disabled = false }
}

// ---- menus, popovers and tips ----
/** What floats: #pop holds a menu or a small form, #tip a name. They are in the dialog while one is open, because nothing else works then. */
const pop = $("#pop"), tipBox = $("#tip");
let popFrom = null, popEnd = null, popRight = false, popAt = 0;
const popLeft = (e, box, right) => { const w = e.offsetWidth, h = e.offsetHeight, x = right ? box.right - w : box.left, y = box.bottom + 6; e.style.left = Math.max(8, Math.min(x, innerWidth - w - 8)) + "px"; e.style.top = (y + h > innerHeight - 8 && box.top - h - 6 > 8 ? box.top - h - 6 : Math.max(8, Math.min(y, innerHeight - h - 8))) + "px" };
/** Opens a popover with `html` at a button, or at a point { x, y }. `right`: its right edge is that of the button. */
function openPop(at, html, { right = false, menu = false, name = "" } = {}) {
  closePop(); popAt = performance.now(); popEnd = at instanceof Element ? at : null; popRight = right;
  const box = at.getBoundingClientRect?.() || { left: at.x, right: at.x, top: at.y, bottom: at.y - 6 };
  (dlg.open ? dlg : document.body).append(pop);
  pop.innerHTML = html; pop.className = menu ? "menu" : ""; pop.setAttribute("role", menu ? "menu" : "dialog"); pop.setAttribute("aria-label", name || at.ariaLabel || at.textContent?.trim() || "Menu");
  pop.style.minWidth = menu && !right && box.width > 180 ? box.width + "px" : ""; pop.showPopover(); finish(pop); popLeft(pop, box, right);
  popFrom = at instanceof Element ? at : document.activeElement; if (at instanceof Element) at.setAttribute("aria-expanded", true);
  $("[role^=menuitem]:not(:disabled),input,select,textarea,button", pop)?.focus({ preventScroll: true });
}
/** `focus`: back to where it was opened from. */
function closePop(focus) {
  if (!pop.matches(":popover-open")) return;
  pop.hidePopover(); pop.innerHTML = ""; popFrom?.removeAttribute?.("aria-expanded"); if (popFrom?.hasAttribute?.("aria-haspopup")) popFrom.setAttribute("aria-expanded", false);
  if (focus && popFrom?.isConnected) popFrom.focus();
  popFrom = null;
}
/** What is in a menu. An item is { text, act, arg, sign, keys, danger, on, off, href }, "-" a line, a text a title. `on` puts a tick beside it. */
const menuItems = all => all.filter(Boolean).map(i => i === "-" ? "<hr>" : typeof i === "string" ? `<p>${i}</p>` : i.href ? `<a role="menuitem" tabindex="-1" href="${esc(i.href)}">${i.sign ? sign(i.sign) : ""}<span>${i.text}</span></a>`
  : `<button type="button" role="${i.on == null ? "menuitem" : "menuitemradio"}" ${i.on == null ? "" : `aria-checked="${!!i.on}"`} tabindex="-1" class="${i.danger ? "danger" : ""}" data-act="${i.act}" data-arg="${esc(i.arg ?? "")}" ${i.off ? "disabled" : ""}>${i.sign ? sign(i.sign) : ""}<span>${i.text}</span>${i.on ? sign("tick") : ""}${i.keys ? `<kbd>${i.keys}</kbd>` : ""}</button>`).join("");
/** Opens a menu at a button or a point, as after a right click. */
const openMenu = (at, items, more = {}) => openPop(at, menuItems(items), { ...more, menu: true });
/** A button that opens a menu. `items` as above; `text` may have a sign. With no text it has three dots, for a row of a table. */
const menuBtn = (items, { text = "", name = "More", cls = "", right = true } = {}) => `<span class="has-menu"><button type="button" class="${text ? "" : "only ghost small"} ${cls}" data-menu="${right ? "right" : "left"}" aria-haspopup="menu" aria-expanded="false" ${text ? "" : `aria-label="${name}" data-tip="${name}"`}>${text || sign("more")}</button><template>${menuItems(items)}</template></span>`;
document.addEventListener("click", e => {
  const b = e.target.closest("[data-menu]");
  if (b) { e.stopPropagation(); if (popFrom === b) return closePop(true); openPop(b, b.nextElementSibling.innerHTML, { menu: true, right: b.dataset.menu === "right" }); return }
  const from = popFrom;
  if (e.target.closest("#pop [role^=menuitem]")) { from?.focus?.({ preventScroll: true }); setTimeout(() => popFrom === from && closePop()) } // a dialog that opens now gives the focus back to there
  else if (from && !e.target.closest("#pop")) { closePop(); if (from.contains(e.target)) e.stopPropagation() } // a second click on its button only closes it
}, true);
document.addEventListener("keydown", e => {
  if (!popFrom) return;
  if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); return closePop(true) }
  if (!pop.classList.contains("menu")) return;
  if (e.key === "Tab") return closePop(true);
  const all = $$("[role^=menuitem]:not(:disabled)", pop), now = all.indexOf(document.activeElement), to = { ArrowDown: now + 1, ArrowUp: now - 1 + (now < 0), Home: 0, End: -1 }[e.key];
  if (to != null) { e.preventDefault(); all.at(to % all.length)?.focus() }
  else if (/^\S$/.test(e.key) && !e.ctrlKey && !e.metaKey) { const next = [...all.slice(now + 1), ...all.slice(0, now + 1)].find(i => i.textContent.trim().toLowerCase().startsWith(e.key.toLowerCase())); next?.focus() }
}, true);
addEventListener("resize", () => closePop());
// it goes along with its button, until that leaves the view; one at a point goes away
addEventListener("scroll", e => {
  if (!popFrom || pop.contains(e.target)) return;
  const box = popEnd?.getBoundingClientRect();
  if (!box ? performance.now() - popAt > 150 : !popEnd.isConnected || box.bottom < 0 || box.top > innerHeight) closePop(); else if (box) popLeft(pop, box, popRight);
}, true);

/** The name of what has data-tip, for a pointer that rests on it and for the keyboard. */
let tipTimer = 0;
const hideTip = () => { clearTimeout(tipTimer); if (tipBox.matches(":popover-open")) tipBox.hidePopover() };
function showTip(e) {
  if (!e.isConnected || !e.dataset.tip || e === popFrom) return;
  (dlg.open ? dlg : document.body).append(tipBox);
  tipBox.textContent = e.dataset.tip; tipBox.showPopover();
  const box = e.getBoundingClientRect(), beside = e.dataset.side === "right";
  if (beside) { tipBox.style.left = box.right + 8 + "px"; tipBox.style.top = box.top + (box.height - tipBox.offsetHeight) / 2 + "px" }
  else popLeft(tipBox, { left: box.left + box.width / 2 - tipBox.offsetWidth / 2, top: box.top, bottom: box.bottom });
}
document.addEventListener("pointerover", e => { const t = e.target.closest?.("[data-tip]"); hideTip(); if (t && e.pointerType === "mouse") tipTimer = setTimeout(showTip, 350, t) });
let tabbed = false; // only a person who goes there by key sees it, not one whose focus was put there
document.addEventListener("keydown", e => { tabbed = e.key === "Tab"; if (e.key === "Escape") hideTip() }, true);
document.addEventListener("focusin", e => { hideTip(); if (tabbed && e.target.matches("[data-tip]:focus-visible")) showTip(e.target); tabbed = false });
document.addEventListener("pointerdown", hideTip);

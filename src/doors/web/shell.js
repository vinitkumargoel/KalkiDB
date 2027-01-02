"use strict";
// What stands around every page: the sidebar, the bar on top, the tabs at the bottom of a phone, light and dark; and how a page is drawn into it.

// ---- the pages ----
/** Name of each page. One is in the sidebar once V has it. */
const NAV = { overview: "Overview", metrics: "Metrics", logs: "Logs", alerts: "Alerts", databases: "Databases", collections: "Collections", "slow-queries": "Slow queries", console: "Console", connections: "Connections", buckets: "Buckets", files: "Files", targets: "Event targets", users: "Users", "api-keys": "API keys", agents: "Agents", changes: "Change log", replication: "Replication", sharding: "Sharding", backups: "Backups", server: "Server", account: "Your account" };
const GROUPS = { Monitor: ["overview", "metrics", "logs", "alerts"], Database: ["databases", "collections", "console", "slow-queries", "connections"], Storage: ["buckets", "targets"], Access: ["users", "api-keys", "agents", "changes"], System: ["replication", "sharding", "backups", "server"] };
/** The pages that a phone has at the bottom, with names that fit there. */
const THUMB = { overview: "Overview", collections: "Data", buckets: "Buckets", metrics: "Metrics" };
const waitCount = () => D.waits4me?.length ? num(D.waits4me.length) : "";
const inside = () => ME.auth === false || !!ME.user;
/** The address is #page or #page/part/part: where() is the page, rest() is what follows it. hrefTo("databases", "shop") makes one. */
const where = () => { const w = location.hash.slice(1).split("/")[0]; return V[w] ? w : "overview" };
const rest = () => location.hash.split("/").slice(1).filter(Boolean).map(p => { try { return decodeURIComponent(p) } catch { return p } });
const hrefTo = (page, ...more) => "#" + [page, ...more.map(encodeURIComponent)].join("/");
/** The entry of the sidebar that a page belongs to: its own, or the one that it names as `under`. */
const homeOf = w => V[w].under || w;

// ---- light and dark ----
const kept = (k, v) => { try { if (v === undefined) return localStorage.getItem(k); if (v === null) localStorage.removeItem(k); else localStorage.setItem(k, v) } catch { } return null };
const themeNow = () => document.documentElement.dataset.theme || (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light");
if (kept("theme")) document.documentElement.dataset.theme = kept("theme");
/** The sidebar is folded when the person did that, and in a narrow window unless they opened it there. */
const fitNav = () => { const k = kept("nav"); if (k === "folded" || k !== "open" && innerWidth <= 1080) document.documentElement.dataset.nav = "folded"; else delete document.documentElement.dataset.nav };
fitNav(); addEventListener("resize", fitNav);
matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => { if (inside()) draw() });

// ---- the frame ----
const KEY = /Mac|iP/.test(navigator.platform) ? "⌘" : "Ctrl ";
const seekBtn = () => `<button type="button" class="seek" data-act="search" aria-label="Search">${sign("search")}<span>Search</span><kbd>${KEY}K</kbd></button>`;
function navLinks() {
  const now = homeOf(where()), count = { "slow-queries": missing().length || "", agents: waitCount() };
  return Object.entries(GROUPS).map(([g, all]) => `<div><h2>${g}</h2>${all.filter(k => V[k]).map(k => `<a href="#${k}" data-name="${NAV[k]}" ${k === now ? 'aria-current="page"' : ""}>${sign(k)}<span>${NAV[k]}</span>${k in count ? `<b ${k === "agents" ? 'id="nwaits"' : ""}>${count[k]}</b>` : ""}</a>`).join("")}</div>`).join("");
}
function thumbLinks() {
  const now = homeOf(where());
  return Object.entries(THUMB).map(([k, t]) => `<a href="#${k}" ${k === now ? 'aria-current="page"' : ""}>${sign(k)}<span>${t}</span></a>`).join("") + `<button type="button" id="menu" data-act="menu" aria-expanded="false" aria-controls="nav" ${now in THUMB || !Object.values(GROUPS).flat().includes(now) ? "" : 'class="now"'}>${sign("menu")}<span>Menu</span></button>`;
}
/** Where one is. A page may add to it with crumbs(): a list of texts, or of [text, address] for those that lead somewhere. */
function crumbLine() {
  const w = where(), home = homeOf(w), more = D.shown === w && !D.fail && V[w].crumbs?.() || [];
  const all = [more.length ? [NAV[home], "#" + home] : NAV[home], ...more];
  return all.map((c, i) => { const [t, to] = [].concat(c), text = `<span>${esc(plain(String(t)))}</span>`; return i === all.length - 1 ? `<b aria-current="page">${text}</b>` : to ? `<a href="${esc(to)}">${text}</a>` : `<i>${text}</i>` }).join("");
}
const brand = () => { const gone = D.fail?.code === "gone"; return `<button type="button" class="brand" data-act="aboutserver" aria-haspopup="menu" aria-expanded="false" aria-label="Server ${esc(address())}"><span class="${gone ? "gone" : ""}">${gone ? "Can't be reached" : esc(address())}</span>${sign("both")}</button>` };
const account = () => `<button type="button" class="who" data-act="account" aria-haspopup="menu" aria-expanded="false" aria-label="${ME.auth ? `Account of ${esc(ME.user)}` : "Theme and sign-in"}">${ME.auth ? face(ME.user) : `<i class="face" aria-hidden="true">${sign("lock")}</i>`}</button>`;
const frame = () => `<div class="shell"><header class="top"><a class="home" href="#overview" aria-label="KalkiDB, to the overview"><img src="icon.svg" alt=""><span>KalkiDB</span></a><div id="brand"></div><nav class="crumbs" id="crumbs" aria-label="Where you are"></nav>${seekBtn()}${btn("connect", `${sign("connections")}<span>Connect</span>`, "to-connect")}<span id="light"></span><div id="who"></div></header>
<div class="nav" id="nav"><nav class="links" id="links" aria-label="Main"></nav><div class="nav-foot"><button type="button" class="ghost fold" data-act="fold" aria-label="Fold the sidebar (${KEY}B)">${sign("panel")}<span>Fold sidebar</span></button></div></div>
<div class="page"><main tabindex="-1"></main></div><nav class="thumb" id="thumb" aria-label="Quick"></nav></div>`;

// ---- drawing ----
let turn = 0;
function draw(keep = true) {
  const app = $("#app"), y = scrollY, w = where();
  closeSide(); closePop(); closeNav();
  if (!inside()) { document.title = "Sign in · KalkiDB"; app.innerHTML = ME.auth ? door() : `<main>${alert(esc(ME.failed || "Loading."), ME.failed ? "bad" : "info")}</main>`; return }
  document.title = `${[...D.shown === w && V[w].crumbs?.().slice(-1).map(c => plain(String([].concat(c)[0]))) || [], NAV[homeOf(w)]].join(" · ")} · KalkiDB`;
  if (!$(".shell", app)) app.innerHTML = frame();
  put("brand", brand()); put("links", navLinks()); put("who", account()); put("thumb", thumbLinks()); put("crumbs", crumbLine());
  put("light", signBtn("theme", themeNow() === "dark" ? "sun" : "moon", "Change between light and dark", "", "ghost"));
  const main = $("main", app);
  main.className = D.shown === w && V[w].cls || "";
  main.innerHTML = D.fail ? head(NAV[w] || NAV[homeOf(w)]) + alert(explained(D.fail)) + (D.fail.code === "gone" ? `<div>${btn("reload", "Try again")}</div>` : "") : D.shown === w ? V[w].html() : head(NAV[w] || NAV[homeOf(w)], "Loading.") + soon();
  finish(main); linksEdge(); if (!keep) $(".links a[aria-current]")?.scrollIntoView({ block: "nearest" });
  scrollTo(0, keep ? y : 0);
}
/** Gets what the screen needs, then draws it, unless the person has gone on meanwhile. */
async function load(keep = true, what = V[where()].load) {
  const mine = ++turn, w = where();
  if (!inside()) return draw();
  try { await what(); if (mine !== turn) return; D.fail = null } catch (e) { if (mine !== turn || !inside()) return; if (!(e instanceof Refused)) console.error(e); if (e.code === 13 && !location.hash) return void (location.hash = "collections"); D.fail = e }
  D.shown = w;
  draw(keep);
}
const go = () => { D.fail = null; D.shown = null; draw(false); return load(false) };
const again = () => load(true, V[where()].load), part = () => load(true, loadColl);

/** Says at which end the list of pages goes on, for a window that is too low for it: that end fades. */
const linksEdge = () => { const e = $("#links"); if (e) e.dataset.more = `${e.scrollTop > 4 ? "up" : ""} ${e.scrollTop + e.clientHeight < e.scrollHeight - 4 ? "down" : ""}` };
document.addEventListener("scroll", e => { if (e.target.id === "links") linksEdge() }, true); addEventListener("resize", linksEdge);
/** The sheet with all pages, on a phone. What is behind it can't be reached meanwhile. */
function showNav(on) {
  $(".shell").classList.toggle("open", on); $(".top").inert = $(".page").inert = $(".thumb").inert = on; $("#menu").setAttribute("aria-expanded", on);
  if (on) { linksEdge(); ($(".links a[aria-current]") || $(".links a")).focus() }
}
const closeNav = focus => { if ($(".shell.open")) { showNav(false); if (focus) $("#menu").focus() } };
Object.assign(ACT, {
  /** On a phone: all pages, in a sheet from the bottom. */
  menu: () => showNav(true),
  fold: () => { const on = document.documentElement.dataset.nav !== "folded"; kept("nav", on ? "folded" : innerWidth <= 1080 ? "open" : null); fitNav(); linksEdge(); $$(".chart").forEach(chart) },
  /** To the other of light and dark, or to the one that is asked for: light, dark or system. */
  theme: a => { const t = a || (themeNow() === "dark" ? "light" : "dark"); if (t === "system") delete document.documentElement.dataset.theme; else document.documentElement.dataset.theme = t; kept("theme", t === "system" ? null : t); draw() },
  aboutserver: (_, b) => openMenu(b, [`KalkiDB ${esc(ME.version || "")}`, { text: "Copy address", act: "copy", arg: uri("<password>"), sign: "copy" }, { text: "Connect a program", act: "connect", sign: "connections" }, "-", V.server && { text: "Server settings", href: "#server", sign: "server" }, V.replication && { text: ME.set ? `Replica set ${esc(ME.set)}` : "Replication", href: "#replication", sign: "replication" }]),
  account: (_, b) => { const t = document.documentElement.dataset.theme || "system"; openMenu(b, [ME.auth ? `Signed in as ${esc(ME.user)}${ME.db && ME.db !== "admin" ? `, a user of ${esc(ME.db)}` : ""}` : "No sign-in: the page is only for this machine", "-", "Theme", ...[["light", "Light", "sun"], ["dark", "Dark", "moon"], ["system", "System", "system"]].map(([k, text, sign]) => ({ text, act: "theme", arg: k, sign, on: k === t })), ...V.account ? ["-", { text: ME.auth ? NAV.account : "Settings", href: "#account", sign: "account" }] : ME.auth ? ["-", { text: "Two-step sign-in", act: "twostep", sign: "shield" }] : [], ...ME.auth ? [{ text: "Users", href: "#users", sign: "users" }, { text: "Sign out", act: "signout", sign: "out" }] : []], { right: true }) },
});
/** The folded sidebar has signs only, so each shows its name. */
document.addEventListener("pointerover", e => { const a = e.target.closest?.(".links a,.fold"); if (!a) return; if (document.documentElement.dataset.nav === "folded" && innerWidth > 760) { a.dataset.tip = a.dataset.name || `Unfold the sidebar (${KEY}B)`; a.dataset.side = "right" } else delete a.dataset.tip }, true);

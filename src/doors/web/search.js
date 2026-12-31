"use strict";
// The search over everything, Ctrl K.

// ---- the search over everything ----
/** Where it can lead: name, what that is, its sign, and what a choice of it does, as the name and argument of an action. */
function places() {
  const pages = Object.entries(NAV).filter(([k]) => k !== "files").map(([k, t]) => [t, "Page", k, "goto", k]);
  const colls = Object.entries(D.colls).flatMap(([db, all]) => HIDDEN.has(db) ? [] : all.map(c => [`${db}.${c.name}`, c.type === "view" ? "View" : "Collection", "collections", "open", `${db}.${c.name}`]));
  return [...pages, ...colls, ...(F.buckets || []).map(b => [b.name, "Bucket", "buckets", "gobucket", b.name])];
}
function found(q) {
  const parts = q.toLowerCase().split(/\s+/).filter(Boolean), all = places().filter(p => parts.every(w => p[0].toLowerCase().includes(w))).slice(0, 12);
  return all.map(([t, kind, s, act, arg], i) => `<button type="button" role="option" class="hit" data-act="${act}" data-arg="${esc(arg)}" aria-selected="${!i}">${sign(s)}<span class="cut">${esc(plain(t))}</span><span class="help">${kind}</span></button>`).join("") || '<p class="help none">Nothing has that name.</p>';
}
async function openSearch() {
  if (!inside() || dlg.open) return;
  dlg.innerHTML = `<div class="search-all"><label class="with">${sign("search")}<input id="q" placeholder="Go to a page, a collection or a bucket" aria-label="Search" autocomplete="off" spellcheck="false" role="combobox" aria-expanded="true" aria-controls="hits"></label><div id="hits" role="listbox" aria-label="Found">${found("")}</div><p class="help keys"><kbd>↑</kbd> <kbd>↓</kbd> to choose, <kbd>Enter</kbd> to open, <kbd>Esc</kbd> to close</p></div>`;
  dlg.className = "find-all"; dlg.showModal(); $("#q").focus();
  // names that no page has asked for yet
  await Promise.all([formNames().catch(() => {}), F.buckets ? null : may(askFiles("buckets").catch(() => null)).then(r => { if (r) { F.buckets = r.buckets; F.writes = r.writes } })]);
  if ($("#q")) $("#hits").innerHTML = found($("#q").value);
}
function searchKey(e) {
  const all = $$(".hit", dlg), now = all.findIndex(h => h.getAttribute("aria-selected") === "true"), step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
  if (step && all.length) { e.preventDefault(); all[now]?.setAttribute("aria-selected", false); const to = all[(now + step + all.length) % all.length]; to.setAttribute("aria-selected", true); to.scrollIntoView({ block: "nearest" }) }
  if (e.key === "Enter") { e.preventDefault(); all[now]?.click() }
}

Object.assign(ACT, { search: openSearch });

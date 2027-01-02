"use strict";
// The pieces of screens that ask or show a lot: forms in steps, panes that one can resize, what is selected, changes that are not saved yet, filters
// that are set, and what differs between two texts. Any page may use them, like those of ui.js. DESIGN.md says when to use which.

// ---- forms ----
/** What is done one after another: { title, help, body } of each. */
const stepList = all => `<ol class="p-steps">${all.filter(Boolean).map(s => `<li><div><h3>${s.title}</h3>${s.help ? `<p class="help">${s.help}</p>` : ""}${s.body || ""}</div></li>`).join("")}</ol>`;
/** A part of a long form, with its title at the left where there is room. With `now` it is folded, and says beside its title what is set in it. */
const formPart = (title, help, body, { now = null, open = false } = {}) => now == null ? `<fieldset class="p-part"><legend class="hidden">${title}</legend><div aria-hidden="true"><h3>${title}</h3>${help ? `<p class="help">${help}</p>` : ""}</div><div class="fields">${body}</div></fieldset>`
  : `<details class="p-fold" ${open ? "open" : ""}><summary><b>${title}</b><span class="help cut">${now}</span></summary>${help ? `<p class="help">${help}</p>` : ""}<div class="fields">${body}</div></details>`;
/**
 * A dialog that asks in steps, for what has more than about six fields. `pages`: { name, title, help, html, check } of each. html is a text, or a function
 * of the form that is called each time one comes to that step, as for a summary of all at the end. check(form) throws an Error that says what is wrong.
 * `done` gets the whole form after the last step; an Error of it with `step` leads back to that one.
 */
function guide(title, pages, yes, done, { help = "" } = {}) {
  const html = (p, f) => typeof p.html === "function" ? p.html(f) : p.html;
  ask(title, `<ol class="p-rail">${pages.map((p, i) => `<li><button type="button" data-act="guideto" data-arg="${i}">${p.name}</button></li>`).join("")}</ol>
<div class="p-pages">${pages.map((p, i) => `<section data-step="${i}" hidden><div><h3 tabindex="-1">${p.title || p.name}</h3>${p.help ? `<p class="help">${p.help}</p>` : ""}</div><div class="fields">${typeof p.html === "function" ? "" : p.html}</div></section>`).join("")}</div>`, yes, null, "main", { shape: "wide", help });
  const form = $("form", dlg), end = $("form>.end", dlg), next = $("button:last-child", end), err = $(".err", form), part = i => $(`[data-step="${i}"]`, form);
  let at = 0, far = 0;
  form.noValidate = true; // the browser would stop at a field that is out of sight; each step is looked at when one leaves it
  $(".p-pages", form).append(err);
  end.firstElementChild.insertAdjacentHTML("afterend", btn("guideto", "Back", "p-back"));
  const fine = i => { const wrong = $$("input,select,textarea", part(i)).find(e => !e.disabled && e.checkVisibility() && !e.checkValidity()); if (wrong) { wrong.reportValidity(); return false } pages[i].check?.(new FormData(form)); return true };
  const show = (i, focus = true) => {
    at = i; far = Math.max(far, i); err.hidden = true;
    if (typeof pages[i].html === "function") { const e = $(".fields", part(i)); e.innerHTML = html(pages[i], new FormData(form)); finish(e) }
    pages.forEach((_, n) => { part(n).hidden = n !== i });
    $$(".p-rail button", form).forEach((b, n) => { b.disabled = n > far; b.classList.toggle("past", n < far && n !== i); if (n === i) b.setAttribute("aria-current", "step"); else b.removeAttribute("aria-current") });
    $(".p-rail", form).dataset.of = `Step ${i + 1} of ${pages.length}`;
    $(".p-back", end).hidden = !i; $(".p-back", end).dataset.arg = i - 1;
    next.textContent = i === pages.length - 1 ? yes : "Next"; $(".ask-body", form).scrollTop = 0;
    if (focus) ($("input:not([type=hidden]),select,textarea", part(i)) || $("h3", part(i))).focus({ preventScroll: true });
  };
  /** Goes to a step. On the way forward, each one that is left has to be right. */
  dlg.guideTo = to => { try { while (at < to) { if (!fine(at)) return; show(at + 1, at + 1 === to) } if (at > to) show(to) } catch (e) { err.textContent = e.message; err.hidden = false; err.scrollIntoView({ block: "nearest" }) } };
  dlg.done = async f => {
    if (!fine(at)) return STAY;
    if (at < pages.length - 1) { show(at + 1); return STAY }
    try { return await done(f) } catch (e) { if (e.step != null && e.step !== at) show(e.step); throw e }
  };
  show(0);
}
ACT.guideto = i => dlg.guideTo?.(+i);

// ---- a form that is part of a page, such as settings ----
/** The fields of a form that hold something other than what came from the server. */
const changedIn = form => [...form.elements].filter(e => e.name && !e.disabled && !e.readOnly && (/^(checkbox|radio)$/.test(e.type) ? e.checked !== e.defaultChecked : e.type === "select-multiple" || e.type === "select-one" ? [...e.options].some(o => o.selected !== o.defaultSelected) && !(e.type === "select-one" && e.selectedIndex === 0 && ![...e.options].some(o => o.defaultSelected)) : e.value !== e.defaultValue));
/** Goes at the end of a <form data-keep data-form="…">. It comes up when something has changed, and nobody leaves the page then without a question. */
const keepBar = (yes = "Save changes") => `<p class="err" role="alert" hidden></p><div class="p-keep" hidden><span role="status"></span>${btn("keepnot", "Discard", "small")}<button class="main small">${yes}</button></div>`;
const keptForm = () => $$("main form[data-keep]").find(f => changedIn(f).length);
function seeKept(form) {
  const bar = $(".p-keep", form), names = new Set(changedIn(form).map(e => e.name)).size;
  if (bar) { bar.hidden = !names; $("span", bar).textContent = names ? `${many(names, "change")} not saved` : "" }
}
ACT.keepnot = (_, b) => { b.form.reset(); b.form.dispatchEvent(new Event("input", { bubbles: true })); seeKept(b.form); $("input,select,textarea", b.form)?.focus({ preventScroll: true }) };
for (const t of ["input", "change"]) document.addEventListener(t, e => { const f = e.target.closest?.("form[data-keep]") || e.target.form; if (f?.matches?.("[data-keep]")) seeKept(f) });

// ---- panes ----
/** Two parts beside each other, with a line between them that one drags, or moves with the arrow keys. `key` is the name under which this browser keeps
 * the width. `side`: which of the two has that width, "start" or "end". In a window of up to 1080 px they stand one above the other; with `fold` the one
 * with the width is left out there. */
const panes = (key, a, b, { side: end = "start", size: w = 280, least = 180, most = 560, name = "Width", fold = false } = {}) => `<div class="p-panes ${end} ${fold ? "p-solo" : ""}" data-panes="${key}" data-first="${w}" data-least="${least}" data-most="${most}"><div>${a}</div><div class="p-line" role="separator" tabindex="0" aria-orientation="vertical" aria-label="${name}" aria-valuemin="${least}" aria-valuemax="${most}"></div><div>${b}</div></div>`;
function setPane(e, to) {
  const { panes: key, first, least, most } = e.dataset, room = e.clientWidth ? e.clientWidth - 320 : most, w = Math.round(Math.max(least, Math.min(most, Math.max(least, room), to ?? (+kept("pane-" + key) || first))));
  e.style.setProperty("--at", w + "px"); $(":scope>.p-line", e).setAttribute("aria-valuenow", w);
  if (to != null) kept("pane-" + key, String(w));
  return w;
}
document.addEventListener("pointerdown", e => {
  const line = e.target.closest?.(".p-line"); if (!line || e.button) return;
  const box = line.parentNode, from = e.clientX, first = setPane(box), way = box.classList.contains("end") ? -1 : 1;
  e.preventDefault(); line.focus({ preventScroll: true }); line.setPointerCapture(e.pointerId); line.classList.add("on");
  const move = m => setPane(box, first + way * (m.clientX - from)), stop = () => { line.classList.remove("on"); line.removeEventListener("pointermove", move); dispatchEvent(new Event("panes")) };
  line.addEventListener("pointermove", move); line.addEventListener("lostpointercapture", stop, { once: true });
});
document.addEventListener("dblclick", e => { const line = e.target.closest?.(".p-line"); if (line) { setPane(line.parentNode, +line.parentNode.dataset.first); dispatchEvent(new Event("panes")) } });
document.addEventListener("keydown", e => {
  if (!e.target.matches?.(".p-line") || !/^(Arrow(Left|Right)|Home|End)$/.test(e.key)) return;
  const box = e.target.parentNode, way = box.classList.contains("end") ? -1 : 1, { least, most } = box.dataset;
  e.preventDefault(); setPane(box, e.key === "Home" ? +least : e.key === "End" ? +most : setPane(box) + way * (e.key === "ArrowRight" ? 16 : -16)); dispatchEvent(new Event("panes"));
});
addEventListener("resize", () => $$("[data-panes]").forEach(e => setPane(e)));

// ---- what is selected, and what is filtered ----
/** What one can do with the rows that are selected, over the lower edge of the page. `word`: of one of them. `off`: the act that selects none. */
const pickBar = (n, word, actions, off) => n ? `<div class="p-picks" role="region" aria-label="Selected"><b role="status">${many(n, word)}</b><div class="row">${actions}</div>${signBtn(off, "close", "Select none", "", "ghost")}</div>` : "";
/** The filters that are set: { name, value, act, arg, drop } of each. Its text opens it, its cross calls `drop` with the same argument. */
const chipRow = (all, clear) => all.length ? `<div class="p-chips">${all.map(c => `<span class="p-chip"><button type="button" data-act="${c.act}" data-arg="${esc(c.arg ?? "")}"><span>${c.name}</span><b class="cut">${c.value}</b></button><button type="button" data-act="${c.drop}" data-arg="${esc(c.arg ?? "")}" aria-label="Remove ${c.name}">${sign("close")}</button></span>`).join("")}${clear && all.length > 1 ? btn(clear, "Clear all", "ghost small") : ""}</div>` : "";

// ---- what differs ----
/** The lines of two texts beside each other: [" ", "-" or "+", line]. */
function lineDiff(a, b) {
  const x = a.split("\n"), y = b.split("\n"); let from = 0, xe = x.length, ye = y.length;
  while (from < xe && from < ye && x[from] === y[from]) from++;
  while (xe > from && ye > from && x[xe - 1] === y[ye - 1]) { xe--; ye-- }
  const out = x.slice(0, from).map(l => [" ", l]), n = xe - from, m = ye - from;
  if (n * m > 4e6) out.push(...x.slice(from, xe).map(l => ["-", l]), ...y.slice(from, ye).map(l => ["+", l])); // too long to look for what is the same inside
  else {
    const best = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
    for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) best[i][j] = x[from + i] === y[from + j] ? best[i + 1][j + 1] + 1 : Math.max(best[i + 1][j], best[i][j + 1]);
    for (let i = 0, j = 0; i < n || j < m;) if (i < n && j < m && x[from + i] === y[from + j]) { out.push([" ", x[from + i]]); i++; j++ } else if (i < n && (j === m || best[i + 1][j] >= best[i][j + 1])) out.push(["-", x[from + i++]]); else out.push(["+", y[from + j++]]);
  }
  return [...out, ...x.slice(xe).map(l => [" ", l])];
}
/** What a change does to a document, a policy or settings, to look at before it is saved. Lines that stay are left out, but for three around each change. */
function textDiff(before, after, { title = "Changes", same: none = "Nothing changes." } = {}) {
  const all = lineDiff(before, after), near = all.map(() => false), plus = all.filter(l => l[0] === "+").length, minus = all.filter(l => l[0] === "-").length;
  if (!plus && !minus) return `<p class="help">${none}</p>`;
  all.forEach((l, i) => { if (l[0] !== " ") for (let k = Math.max(0, i - 3); k <= Math.min(all.length - 1, i + 3); k++) near[k] = true });
  let gap = 0, body = ""; const close = () => { if (gap) body += `<span class="gap">${many(gap, "line")} the same</span>`; gap = 0 };
  all.forEach(([k, l], i) => { if (!near[i]) { gap++; return } close(); body += k === " " ? `<span>  ${esc(l)}</span>` : k === "+" ? `<ins>+ ${esc(l)}</ins>` : `<del>- ${esc(l)}</del>` }); close();
  return `<div class="p-diff"><div><span>${title}</span><span><b class="ok">+${num(plus)}</b> <b class="bad">−${num(minus)}</b></span></div><pre tabindex="0">${body}</pre></div>`;
}

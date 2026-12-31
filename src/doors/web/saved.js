"use strict";
// Saved filters and pipelines of a collection, and its recent filters. They stay in this browser: saved ones until they are deleted, also
// after signing out, each user's apart; recent ones until signing out. Read anew each time, so that two tabs don't undo each other.
{
SIGNS.bookmark ??= '<path d="M6 4a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v17l-6-4-6 4z"/>';
const who = () => ME.user ? `${ME.db}.${ME.user}` : "";
const readAll = key => { try { const all = JSON.parse(localStorage.getItem(key)); return all && typeof all === "object" ? all : {} } catch { return {} } };
const read = key => { const l = readAll(key)[who()]?.[ns()]; return Array.isArray(l) ? l : [] };
/** `most`: of how many collections the lists are kept, the latest ones. */
function write(key, list, most = Infinity) {
  const all = readAll(key), mine = all[who()] ||= {};
  delete mine[ns()];
  if (list.length) mine[ns()] = list;
  all[who()] = Object.fromEntries(Object.entries(mine).slice(-most));
  localStorage.setItem(key, JSON.stringify(all));
}

window.recentOf = () => read("explorer.recent").filter(r => typeof r?.filter === "string" && typeof r.sort === "string");
window.noteRecent = (filter, sort) => { try { write("explorer.recent", [{ filter, sort }, ...recentOf().filter(r => r.filter !== filter || r.sort !== sort)].slice(0, 12), 30) } catch { /* then they are gone after a reload */ } };

/** The two things that can be saved: a filter with its sort order, and a pipeline. */
const KINDS_SAVED = {
  filter: {
    title: "Saved filters", one: "filter", save: "Save this filter",
    // what is typed in the field counts, also before Find
    now: () => { const f = $("#xbar form"); const [filter, sort] = f ? ["filter", "sort"].map(k => f.elements[k].value.trim()) : [S.filter, S.sort]; return { filter, sort } },
    any: q => q.filter || q.sort,
    check: q => { parseDoc(q.filter, "A filter"); parseDoc(q.sort, "A sort order") },
    fits: e => typeof e.filter === "string" && typeof e.sort === "string",
    words: e => [e.filter, e.sort && `sort ${e.sort}`].filter(Boolean).join(" "),
    use: e => ACT.xquery(e.filter, e.sort),
    none: "Filter or sort the documents, then save it here under a name.",
  },
  pipe: {
    title: "Saved pipelines", one: "pipeline", save: "Save this pipeline",
    now: () => ({ text: $("[name=pipe]")?.value ?? S.pipe }),
    any: q => q.text.trim(),
    check: () => {}, // one that is half written can be kept too
    fits: e => typeof e.text === "string",
    words: e => e.text.replace(/\s+/g, " "),
    use: e => ACT.xpipeline(e.text),
    none: "Write a pipeline, then save it here under a name.",
  },
};
const keyOf = k => `explorer.saved.${k}`;
const savedOf = k => read(keyOf(k)).filter(e => typeof e?.name === "string" && KINDS_SAVED[k].fits(e));
function keep(k, list) { try { write(keyOf(k), list) } catch { throw Error("Your browser didn't allow saving. Its storage may be full or turned off.") } }

window.savedButton = k => k === "filter"
  ? `<button type="button" class="x-icon" data-act="xsaved" data-arg="filter" aria-haspopup="dialog" aria-label="Saved filters" data-tip="Saved filters">${sign("bookmark")}</button>`
  : `<button type="button" class="small x-with" data-act="xsaved" data-arg="pipe" aria-haspopup="dialog">${sign("bookmark")}Saved</button>`;

Object.assign(ACT, {
  xsaved: (k, b) => {
    const t = KINDS_SAVED[k], all = savedOf(k), can = t.any(t.now());
    openPop(b, `<div class="sv-pop"><p class="sv-title">${t.title}</p>${all.length ? `<ul class="sv-list">${all.map((e, i) => `<li><button type="button" class="sv-use" data-act="xsaveduse" data-arg="${k} ${i}"><b class="cut">${esc(plain(e.name))}</b><span class="mono cut">${paint(plain(t.words(e).slice(0, 200)))}</span></button>${signBtn("xsaveddrop", "trash", esc(`Delete ${plain(e.name)}`), `${k} ${i}`, "sv-drop")}</li>`).join("")}</ul>` : `<p class="help sv-none">${can ? `No saved ${t.one}s for this collection yet.` : t.none}</p>`}${can ? `<div class="sv-end"><button type="button" class="small x-with" data-act="xsavednew" data-arg="${k}">${sign("plus")}${t.save}</button></div>` : ""}<p class="help sv-none">Kept in this browser.</p></div>`);
  },
  xsaveduse: a => {
    const [k, i] = a.split(" "), e = savedOf(k)[i];
    closePop();
    return e && KINDS_SAVED[k].use(e);
  },
  xsavednew: k => {
    const t = KINDS_SAVED[k], q = t.now(), at = ns();
    closePop();
    t.check(q);
    ask(t.save, `<label>Name<input name="name" autocomplete="off" maxlength="80" required></label><p class="help">A saved ${t.one} with the same name is replaced.</p>`, "Save", f => {
      const name = f.get("name").trim();
      if (!name) throw Error("Give it a name.");
      if (ns() !== at) throw Error("Another collection is shown by now. Close this and try again.");
      keep(k, [...savedOf(k).filter(e => e.name !== name), { name, ...q }].sort((a, b) => a.name.localeCompare(b.name)));
      say(`Saved ${name}.`);
    });
  },
  xsaveddrop: a => {
    const [k, i] = a.split(" "), e = savedOf(k)[i];
    closePop();
    if (e) ask(`Delete the saved ${KINDS_SAVED[k].one}?`, `<p><b>${esc(plain(e.name))}</b> is removed from this browser. No document is touched.</p>`, "Delete", () => keep(k, savedOf(k).filter(x => x.name !== e.name)), "danger");
  },
});
}

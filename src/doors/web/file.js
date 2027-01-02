"use strict";
// One file on the page "Files", or some that were selected: looking at them, changing, moving, copying and deleting them, fetching them
// as a zip, and links. src/doors/dashboard/stored answers.

// ---- looking at one ----
const VIEWS = {
  image: (f, url, name) => Number(f.size) <= 50e6 ? `<img class="preview" src="${url}" alt="Preview of ${name}">` : "",
  film: (f, url, name) => `<video class="preview" src="${url}" controls preload="metadata" aria-label="${name}"></video>`,
  sound: (f, url, name) => `<audio class="preview" src="${url}" controls preload="metadata" aria-label="${name}"></audio>`,
};
const viewUrl = (key, version, how) => fileUrl(key, (version ? `&version=${encodeURIComponent(version)}` : "") + (how ? `&view=${how}` : ""));
/** What can be seen of a file here, for the place `id`. Texts are asked for apart, and put in as text and nothing else. */
function preview(f, version = "", id = "look") {
  const seen = VIEWS[f.view]?.(f, esc(viewUrl(f.key, version, 1)), esc(plain(fileName(f.key)))), none = (t, more = "") => `<div class="unseen">${fileSign({ ...f, view: "" })}<p class="help">${t}</p>${more}</div>`;
  return `<div id="${id}" class="look ${seen ? f.view : ""}">${f.view === "text" ? '<p class="help">Loading.</p>' : seen || (f.view === "pdf" ? none("PDFs open in a tab of their own.", `<a class="btn small" href="${esc(viewUrl(f.key, version, 1))}" target="_blank" rel="noopener">Open</a>`) : !Number(f.size) ? none("This file is empty.") : none(f.view === "image" ? "This picture is too large to be shown here." : "There is no preview for this kind of file.", btn("astext", "Show as text", "small", JSON.stringify([f.key, version, Number(f.size), id]))))}</div>`;
}
/** Rows of a table in a text with commas, tabs or semicolons between the values. */
function csvRows(text, most) {
  const first = text.split("\n", 1)[0], by = ["\t", ";", ","].reduce((a, b) => first.split(b).length > first.split(a).length ? b : a, ","), rows = [];
  let row = [], cell = "", inside = false;
  for (let i = 0; i < text.length && rows.length < most; i++) {
    const c = text[i];
    if (inside) { if (c !== '"') cell += c; else if (text[i + 1] === '"') { cell += c; i++ } else inside = false }
    else if (c === '"' && !cell) inside = true;
    else if (c === by) { row.push(cell); cell = "" }
    else if (c === "\n") { row.push(cell.replace(/\r$/, "")); rows.push(row); row = []; cell = "" }
    else cell += c;
  }
  if (rows.length < most && (cell || row.length)) rows.push([...row, cell]);
  return rows;
}
const isNumber = t => /^\s*[-+]?[\d.,]*\d%?\s*$/.test(t);
/** So much of a text gets colours, and so many rows of a table are shown. */
const PAINTED = 65536, CSV_ROWS = 200;
function textHtml(key, text, cut) {
  const lines = text.split("\n").length - (text.endsWith("\n") ? 1 : 0), code = (t, n) => `<div class="f-code"><div class="nums" aria-hidden="true">${Array.from({ length: Math.max(1, n) }, (_, i) => i + 1).join("\n")}</div><pre class="text" tabindex="0">${t}</pre></div>`;
  if (/\.(csv|tsv)$/i.test(key) && text.trim()) {
    const [heads, ...all] = csvRows(text, Infinity), rows = all.slice(0, CSV_ROWS), right = heads.map((_, i) => rows.some(r => r[i]) && rows.every(r => !r[i] || isNumber(r[i])));
    return `<div class="seg two-ways" role="group" aria-label="Show as"><button type="button" data-act="lookas" data-arg="csv" aria-pressed="true">Table</button><button type="button" data-act="lookas" data-arg="code" aria-pressed="false">Text</button></div><div class="csv" tabindex="0"><table><thead><tr>${heads.map((h, i) => `<th class="${right[i] ? "n" : ""}">${esc(plain(h))}</th>`).join("")}</tr></thead><tbody>${rows.map(r => `<tr>${heads.map((_, i) => `<td class="${right[i] ? "n" : ""}">${esc(plain(r[i] ?? ""))}</td>`).join("")}</tr>`).join("")}</tbody></table>${all.length > CSV_ROWS ? `<p class="help">The first ${CSV_ROWS}${cut ? "" : ` of ${num(all.length)}`} rows.</p>` : ""}</div><div hidden>${code(esc(plain(text)), lines)}</div>`;
  }
  if (/\.(json|jsonl|ndjson|geojson)$/i.test(key) && text.length <= PAINTED) {
    let one = false;
    try { JSON.parse(text); one = lines < 3 } catch { /* it is shown as it is */ }
    const t = one ? pretty(text) : plain(text);
    return code(paint(t), t.split("\n").length - (t.endsWith("\n") ? 1 : 0));
  }
  return code(esc(plain(text)), lines);
}
async function loadText(key, version, bytes, id = "look") {
  const mine = $("#" + id);
  let html;
  try {
    const r = await fetch(viewUrl(key, version, "text")), text = await r.text();
    html = r.ok ? `${textHtml(key, text, bytes > 262144)}${bytes > 262144 ? `<p class="help">The first 256 KB of ${size(bytes)}.</p>` : ""}` : `<p class="help">${esc(text)}</p>`;
  } catch { html = `<p class="help">Can't reach the server.</p>` }
  if (mine?.isConnected) mine.innerHTML = html;
}
const publicUrl = key => `${s3Url()}/${F.bucket}/${key.split("/").map(encodeURIComponent).join("/")}`;
const s3Uri = key => `s3://${F.bucket}/${key}`;
const exactly = d => d.toLocaleString("en-GB", { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit", second: "2-digit" });
/** One line that can be copied. */
const line = (t, name) => `<div class="line"><code title="${esc(t)}">${esc(plain(t))}</code>${signBtn("copy", "copy", `Copy ${name}`, t, "ghost")}</div>`;
const pairTable = all => `<table class="pairs"><tbody>${all.map(([k, v]) => `<tr><th scope="row">${esc(plain(k))}</th><td>${esc(plain(v))}</td></tr>`).join("")}</tbody></table>`;
/** The files of the list before and after this one, for the arrows of the large view. */
const besides = key => { const all = listed().map(f => f.key), i = all.indexOf(key); return [i, all.length, all[i - 1], all[i + 1]] };
/** Opens the panel of a file, or of an older version of it. */
async function openFile(key, tr, version = "") {
  const r = await askFiles("card", { bucket: F.bucket, key, ...version && { version } }), { file: f, public: open, versions } = r, name = esc(plain(fileName(key))), id = JSON.stringify([key, version]), dir = key.slice(0, key.lastIndexOf("/") + 1), [, , before, after] = besides(key), at = document.activeElement, inList = at?.closest?.("#fblist"), step = side.contains(at) && at.dataset.act === "file" && at.getAttribute("aria-label");
  F.file = f;
  const more = !F.writes ? "" : version ? btn("bringback", `${sign("restore")}Bring back`, "signed", id) + btn("endversion", `${sign("trash")}Delete this version`, "danger signed", id) : `<button type="button" class="signed" data-act="sidemenu" data-arg="${esc(key)}" aria-haspopup="menu">More${sign("down")}</button>`;
  openSide(name, `<div class="pane">
${version ? alert(`<b>An older version,</b> stored ${exactly(f.at)}.`, "info") : ""}${preview(f, version)}
<div class="row doing"><a class="btn main signed" href="${esc(viewUrl(key, version))}" download>${sign("download")}Download</a>${ME.s3Port && !version ? btn("filelink", `${sign("link")}Share`, "signed", key) : ""}${fqMay(key) ? btn("fqopen", `${sign("console")}Query`, "signed", id) : ""}${more}</div>
<section><h3>Details</h3>${facts([["Type", `${esc(plain(kindOfFile(f)[1]))}<br><span class="help">${esc(f.type)}</span>`], ["Size", `${size(f.size)}${Number(f.size) < 1000 ? "" : ` <span class="help">${num(f.size)} bytes</span>`}`], ["Stored", exactly(f.at)], btFact(f), ["Folder", `<a class="btn-link" data-act="folder" data-arg="${esc(dir)}" href="${esc(placeUrl(F.bucket, dir))}">${esc(plain(`${F.bucket}/${dir}`))}</a>`]])}<div class="tagline"><span class="help">ETag</span>${line(f.etag, "ETag")}</div></section>
<section><h3>Address</h3>${line(s3Uri(key), "S3 address")}${open ? ME.s3Port ? `<div>${state("warn", "Public")}</div><p class="help">Anyone can read this file here, without a key or a link:</p>${line(publicUrl(key), "public address")}` : '<p class="help">Anyone could read this file, but the server runs without --s3.</p>' : `<p class="help">Private: only keys${ME.s3Port ? " and links that you share" : ""} can read it.</p>`}${ME.s3Port || version ? "" : '<p class="help">Links for others need the option --s3. The tab "Connect" on the page Buckets says how.</p>'}</section>
${lkPart(r, key, version)}
${[["Tags", f.tags], ["Own words", f.meta], ["Headers", f.headers]].map(([t, all]) => all.length ? `<section><h3>${t}</h3>${pairTable(all)}</section>` : "").join("")}
<div id="olds"></div></div>`, tr || rowOf(key), { right: (version ? "" : signBtnWith(before ? "" : "disabled", "file", "back", "The file before", before || "", "ghost") + signBtnWith(after ? "" : "disabled", "file", "next", "The next file", after || "", "ghost")) + signBtnWith(version ? "hidden" : "", "bigfile", "expand", "Large view", key, "ghost") });
  side.key = key; markOpen(key);
  // the keyboard stays where it was: in the list, or on the arrow that led here. Closing leads to the row of this file
  const row = rowOf(key), arrows = $$(".head [data-act=file]", side).filter(b => !b.disabled);
  back = row || back;
  (inList ? at.isConnected ? at : row : step && (arrows.find(b => b.getAttribute("aria-label") === step) || arrows[0]) || $(".head [data-act=close]", side))?.focus({ preventScroll: true });
  if (f.view === "text") loadText(key, version, Number(f.size));
  if (versions) await loadOlds(key, version || "now");
}
/** The files before and after the one in the large view, to go to at once: [up to this many on each side]. */
const BESIDE = 6;
function fileStrip(key) {
  const all = listed(), i = all.findIndex(f => f.key === key), near = i < 0 ? [] : all.slice(Math.max(0, i - BESIDE), i + BESIDE + 1);
  return near.length < 2 ? "" : `<nav class="f-strip" aria-label="Files beside this one">${near.map(f => `<button type="button" data-act="bigfile" data-arg="${esc(f.key)}" title="${esc(plain(fileName(f.key)))}" aria-label="${esc(plain(fileName(f.key)))}" ${f.key === key ? 'aria-current="true"' : ""}>${fileSign(f)}</button>`).join("")}</nav>`;
}
/** A file as large as the window allows, with the arrow keys leading to the next. */
async function openLarge(key) {
  const { file: f } = await askFiles("card", { bucket: F.bucket, key }), [i, n, before, after] = besides(key), was = dlg.open && dlg.className === "f-large";
  if (dlg.open && !was) return;
  const arrow = (to, k, t) => to ? signBtn("bigfile", k, t, to, `go ${k}`) : "";
  dlg.className = "f-large";
  dlg.innerHTML = `<div class="head"><div class="named">${fileSign({ ...f, view: "" })}<div><h2 title="${esc(plain(key))}">${esc(plain(fileName(key)))}</h2><p class="help">${esc(plain(kindOfFile(f)[1]))}, ${size(f.size)}${i >= 0 && n > 1 ? `, ${num(i + 1)} of ${num(n)}` : ""}</p></div></div><div class="row"><a class="btn signed" href="${esc(fileUrl(key))}" download aria-label="Download">${sign("download")}<span>Download</span></a><button type="button" class="signed" data-act="largeinfo" data-arg="${esc(key)}" aria-label="Details">${sign("info")}<span>Details</span></button>${signBtn("cancel", "close", "Close")}</div></div><div class="f-stage">${arrow(before, "back", "The file before")}${preview(f, "", "biglook")}${arrow(after, "next", "The next file")}</div>${fileStrip(key)}`;
  $(".f-strip [aria-current]", dlg)?.scrollIntoView({ block: "nearest", inline: "center" });
  if (!was) dlg.showModal();
  dlg.focus();
  if (f.view === "text") loadText(key, "", Number(f.size), "biglook");
}
document.addEventListener("keydown", e => {
  if (!dlg.open || dlg.className !== "f-large") return;
  if (e.key === " " && !e.target.matches("button,a,video,audio")) { e.preventDefault(); return dlg.close() }
  if (/^Arrow(Left|Right)$/.test(e.key) && !e.target.matches("video,audio,.text,.csv")) { e.preventDefault(); $(`.go.${e.key === "ArrowLeft" ? "back" : "next"}`, dlg)?.click() }
});

// ---- older versions and deleted files ----
/** The versions of a file in its panel, the newest first. `now`: the one that is open. */
async function loadOlds(key, now, after) {
  const box = $("#olds"), r = await askFiles("versions", { bucket: F.bucket, key, ...after && { after } });
  if (!box?.isConnected) return;
  const row = v => {
    const here = now === "now" ? v.latest && !v.gone : v.version === now, id = JSON.stringify([key, v.version]);
    return `<div class="f-did ${here ? "here" : ""}"><div class="row"><b>${exactly(v.at)}</b><span class="help">${v.gone ? "Deleted" : size(v.size)}</span>${v.latest && !v.gone ? state("ok", "The file now") : ""}${lkBadge(v)}${here ? '<span class="help">Shown above</span>' : ""}</div>${here ? "" : `<div class="row">${v.gone ? "" : v.latest ? btn("file", "Look", "small", key) : btn("oldfile", "Look", "small", id) + `<a class="btn small" href="${esc(viewUrl(key, v.version))}" download>Download</a>`}${F.writes && !v.latest && !v.gone ? btn("bringback", "Bring back", "small", id) : ""}${F.writes && !v.latest ? btn("endversion", "Delete", "small danger", id) : ""}</div>`}</div>`;
  };
  $(".more", box)?.remove();
  if (!after) box.innerHTML = "<section><h3>Versions</h3></section>";
  $("section", box).insertAdjacentHTML("beforeend", r.files.map(row).join("") + (r.after ? `<div class="more">${btn("moreolds", "Show more", "small", JSON.stringify([key, now, r.after]))}</div>` : ""));
}
/** The panel of a file that was deleted. */
async function openGone(key, tr) {
  openSide(esc(plain(fileName(key))), `<div class="pane">${alert("<b>This file was deleted.</b> Its versions are kept.", "info")}<div class="row doing">${F.writes ? btn("undelete", `${sign("restore")}Bring back`, "main signed", key) : ""}</div><section><h3>Address</h3>${line(s3Uri(key), "S3 address")}</section><div id="olds"></div></div>`, tr || rowOf(key));
  side.key = key; markOpen(key);
  await loadOlds(key, "gone");
}

// ---- what is said of it ----
const FILE_HEADERS = [["cache-control", "Cache-Control", "max-age=3600"], ["content-disposition", "Content-Disposition", 'attachment; filename="photo.jpg"'], ["content-encoding", "Content-Encoding", "gzip"], ["content-language", "Content-Language", "en"], ["expires", "Expires", "Thu, 31 Dec 2026 12:00:00 GMT"]];
const pairRow = (kind, [k, v] = ["", ""]) => `<div class="place keyplace"><label>Name<input name="${kind}-name" value="${esc(k)}" autocomplete="off" spellcheck="false"></label><label>Value<input name="${kind}-value" value="${esc(v)}" autocomplete="off" spellcheck="false"></label>${btn("dropplace", "Remove", "small")}</div>`;
const pairPart = (kind, title, help, all) => `<div class="places"><h3>${title}</h3><p class="help">${help}</p>${all.map(p => pairRow(kind, p)).join("")}<div>${btn("addpair", "Add", "small", kind)}</div></div>`;
const pairsFrom = (f, kind) => { const v = f.getAll(kind + "-value"); return f.getAll(kind + "-name").map((k, i) => [k.trim(), v[i].trim()]).filter(p => p[0] || p[1]) };
function editFile() {
  const f = F.file, bucket = F.bucket;
  ask(`Change ${esc(plain(fileName(f.key)))}`, `<label>Type<input name="type" value="${esc(f.type)}" autocomplete="off" spellcheck="false" required><span class="help">Programs and browsers get the file with this type.</span></label>
${pairPart("tag", "Tags", "Up to 10. Rules for old files can go by them.", f.tags)}${pairPart("meta", "Own words", "Whatever your programs want to know of the file. A program gets each as a header that begins with x-amz-meta-.", f.meta)}
<details ${f.headers.length ? "open" : ""}><summary>Headers</summary><div class="fields">${FILE_HEADERS.map(([k, t, e]) => `<label>${t}<input name="${k}" value="${esc(f.headers.find(h => h[0] === k)?.[1] || "")}" placeholder="${esc(e)}" autocomplete="off" spellcheck="false"></label>`).join("")}</div></details>`, "Save", async g => {
    const now = { type: g.get("type").trim(), headers: FILE_HEADERS.map(([k]) => [k, g.get(k).trim()]).filter(h => h[1]), meta: pairsFrom(g, "meta"), tags: pairsFrom(g, "tag") }, text = v => JSON.stringify(Array.isArray(v) ? [...v].sort() : v);
    // (only what is another now, so that nothing old is refused)
    await askFiles("describe", { bucket, key: f.key, etag: f.etag, ...Object.fromEntries(Object.entries(now).filter(([k, v]) => text(v) !== text(f[k]))) });
    await newFolder(); say("Saved."); await openFile(f.key);
  });
}

// ---- moving, copying and deleting ----
const samples10 = all => `<pre>${esc(all.slice(0, 10).map(plain).join("\n"))}${all.length > 10 ? `\nand ${num(all.length - 10)} more` : ""}</pre>`;
/** The work on many files that goes on now, or its end. `of`: how many files there are, if that is known. */
function workBar() {
  const w = F.work;
  if (!w) return "";
  const n = w.stayed?.length, fails = w.wrong || n;
  const more = w.over ? [w.back && !w.wrong ? btn("undowork", `${sign("restore")}Undo`, "small signed") : "", w.again ? btn("overwork", n === 1 ? "Replace it" : `Replace these ${num(n)}`, "small") : "", w.at && (w.files || w.n) && !(where() === "files" && F.bucket === w.at[0] && F.folder === w.at[1]) ? btn("openwork", "Open folder", "small") : ""].join("") : "";
  return `<section class="ups work" aria-label="Work on files"><div class="head"><div class="how">${w.over ? state(w.wrong ? "bad" : n ? "warn" : "ok", esc(w.text())) : `<span>${esc(w.text())}</span>`}</div>${w.over ? btn("clearwork", "Close", "small") : btn("stopwork", "Stop", "small")}</div>${w.over ? "" : `<span class="meter all ${w.of ? "" : "unsure"}">${bar(w.of ? 100 * Math.min(1, ((w.files || 0) + (w.n || 0) + (n || 0)) / w.of) : 100)}</span>`}${fails ? `<div class="workmore">${w.wrong ? `<p>${esc(plain(w.wrong))}</p>` : ""}${n ? `<p>${n === 1 ? "This one stayed, as there is a file of its name" : `${num(n)} stayed, as there are files of their names`} already:</p>${samples10(w.stayed)}` : ""}</div>` : ""}${more ? `<div class="workends">${more}</div>` : ""}</section>`;
}
/** The head of the page has numbers of the bucket, and they are others now. */
const bucketChanged = () => { if (typeof bucketAgain === "function" && where() === "files") bucketAgain().catch(() => {}) };
/** Goes on with something in steps, each of which the server ends within some seconds. `step` gives false when nothing is left. */
async function workOn(w, step, done) {
  if (F.work && !F.work.over) throw Error("Something else is still going on. Wait until it has ended, or stop it.");
  F.work = w; put("work", workBar());
  try { while (!w.stop && await step()) put("work", workBar()) } catch (e) { w.wrong = e.message }
  w.over = true; done?.();
  F.picked.clear(); FT.stale = true;
  if (where() === "files" && F.tab === "files" && !dlg.open) await newFolder();
  put("work", workBar()); bucketChanged();
}
/** Takes files and folders to another place. `all`: [{ keys or prefix, base, to }]. `of`: how many files that are, if it is known. `fresh`: nothing
 * was at the new place of the folders before, so that all that is there then can go back. */
function carry(bucket, toBucket, all, moves, over, { of = 0, fresh = false, at = null, back = false } = {}) {
  const w = { files: 0, bytes: 0, of, at: at && [toBucket, at], stayed: [], text: () => `${many(w.files, "file")} ${back ? "moved back" : moves ? "moved" : "copied"}${w.bytes ? `, ${size(w.bytes)}` : ""}${w.over ? w.stop ? ". Stopped" : "" : w.of ? ` of ${num(w.of)}` : " so far"}.` };
  const todo = all.filter(t => t.prefix || t.keys.length), first = todo.map(t => ({ ...t }));
  return workOn(w, async () => {
    const t = todo[0], r = await askFiles("carry", { bucket, toBucket, base: t.base, to: t.to, moves, over, ...t.prefix ? { prefix: t.prefix, after: t.after || "" } : { keys: t.keys.slice(0, 1000) } });
    w.files += Number(r.files); w.bytes += Number(r.bytes); w.stayed.push(...r.stayed);
    if (t.prefix ? r.next : t.keys.length > r.n) { if (t.prefix) t.after = r.next; else t.keys = t.keys.slice(r.n) } else todo.shift();
    return todo.length;
  }, () => {
    const stayed = new Set(w.stayed), to = (t, k) => t.to + k.slice(t.base.length);
    if (w.stop || w.wrong) return;
    // (what was replaced can't come back, and of a folder that had files before nobody knows which ones came)
    if (moves && !over && !back && w.files && first.every(t => !t.prefix || fresh && !stayed.size)) w.back = () => carry(toBucket, bucket, first.map(t => t.prefix ? { prefix: to(t, t.prefix), base: t.to, to: t.base } : { keys: t.keys.filter(k => !stayed.has(k)).map(k => to(t, k)), base: t.to, to: t.base }), true, false, { of: w.files, back: true });
    const which = k => first.find(t => t.prefix ? k.startsWith(t.prefix) : t.keys.includes(k));
    if (stayed.size) w.again = () => carry(bucket, toBucket, first.map(t => ({ keys: w.stayed.filter(k => which(k) === t), base: t.base, to: t.to })), moves, true, { of: stayed.size, at });
  });
}
/** A new name in the same folder. */
function askRename(key) {
  const bucket = F.bucket, folder = key.endsWith("/") && !fileOf(key), name = fileName(key), base = key.slice(0, key.replace(/\/$/, "").length - name.length), stem = folder || name.lastIndexOf(".") < 1 ? name.length : name.lastIndexOf(".");
  ask(`Rename ${esc(plain(name))}`, `<label>New name<input name="name" value="${esc(name)}" autocomplete="off" spellcheck="false" required></label><p class="help">Links to the old name stop working, and programs have to ask for the new one.</p>`, "Rename", async f => {
    const to = f.get("name").trim();
    if (!to || /^\/|\/$/.test(to)) throw Error("Give it a name.");
    if (to === name) throw Error("This is its name already. Choose another.");
    const there = folder ? await askFiles("list", { bucket, prefix: `${base}${to}/` }).then(r => r.files.length + r.folders.length) : (await askFiles("there", { bucket, keys: [base + to] })).keys.length;
    if (there) throw Error(`There is ${folder ? "a folder" : "a file"} with this name already. Choose another.`);
    closeSide();
    carry(bucket, bucket, [folder ? { prefix: key, base: key, to: `${base}${to}/` } : { keys: [key], base: key, to: base + to }], true, false, { fresh: true }).catch(e => say(e.message));
  });
  $("[name=name]", dlg).setSelectionRange(0, stem);
}
/** Moves or copies to another folder or bucket. One that is copied can have another name there. */
function askPlace(keys, folders, moves) {
  const bucket = F.bucket, n = keys.length + folders.length, one = n === 1, key = keys[0] || folders[0], name = one ? fileName(key) : "", base = one ? key : listBase(), from = one ? key.slice(0, key.replace(/\/$/, "").length - name.length) : base, word = moves ? "Move" : "Copy";
  const what = one ? esc(plain(name)) : folders.length ? `${num(n)} entries` : many(n, "file"), all = [...folders.map(k => [k, null]), ...keys.map(k => [k, fileOf(k) || (F.file?.key === k ? F.file : { key: k, type: "", size: 0 })])];
  const goods = `<div class="pl-goods">${all.slice(0, 4).map(([k, f]) => `<span>${f ? fileSign({ ...f, view: F.bucket === bucket ? f.view : "" }) : FOLDER_SIGN()}<span class="cut">${esc(plain(fileName(k)))}</span></span>`).join("")}${n > 4 ? `<span class="help">and ${num(n - 4)} more</span>` : ""}</div>`;
  ask(`${word} ${what}`, `${one ? "" : goods}<label>To bucket<select name="to" data-change="placebucket">${F.buckets.map(b => `<option ${b.name === bucket ? "selected" : ""}>${esc(b.name)}</option>`).join("")}</select></label>
<div class="pl-pick"><div id="placepath" class="pl-path"></div><div id="places" class="placed" aria-label="Folders"></div><label class="pl-name">To folder<input name="name" value="${esc(from)}" placeholder="No folder" autocomplete="off" spellcheck="false"></label></div>${one && !moves ? `<label>Name of the copy<input name="called" value="${esc(name)}" autocomplete="off" spellcheck="false" required></label>` : ""}
<div class="pl-sums"><p id="becomes" role="status"></p><div id="placeclash" role="status"></div><label class="check"><input type="checkbox" name="over" data-change="placeover"><span>Replace files with the same name<span class="help">If this is off, those files are skipped.</span></span></label></div>${moves ? `<p class="help">Links to the old ${one ? "name" : "names"} stop working.</p>` : ""}`, word, async f => {
    const to = placeTo(f);
    if (one && !to.called) throw Error("Give it a name.");
    if (to.same) throw Error("This is where it is already. Choose another folder or bucket.");
    const seen = PL.seen?.at === to.at ? PL.seen : null;
    closeSide();
    carry(bucket, to.bucket, PL.parts(to), moves, !!f.get("over"), { of: seen?.whole ? seen.n : folders.length ? 0 : keys.length, fresh: !!seen?.whole && !seen.all.length, at: to.dir }).catch(e => say(e.message));
  }, "main", { shape: "pl-dialog" });
  Object.assign(PL, {
    bucket, keys, folders, name, seen: null, looks: null, later: 0, turn: null, word, sources: null,
    same: (b, dir, called) => b === bucket && (one ? dir + called === key.replace(/\/$/, "") : dir === base),
    parts: ({ dir, called }) => !one ? [{ keys, base, to: dir }, ...folders.map(prefix => ({ prefix, base, to: dir }))] : folders.length ? [{ prefix: key, base: key, to: `${dir}${called}/` }] : [{ keys, base: key, to: dir + called }],
  });
  showPlaces(bucket, from).catch(() => {}); showBecomes();
}
/** What the dialog for another place knows: what goes there, and which files were found there already, for the place `seen.at`. */
const PL = {};
const asFolder = t => { const p = t.trim().replace(/^\/+|\/+$/g, ""); return p && p + "/" };
/** Where the form leads to. */
function placeTo(f) {
  const bucket = f.get("to"), dir = asFolder(f.get("name")), called = (f.get("called") ?? PL.name).trim().replace(/^\/+|\/+$/g, "");
  return { bucket, dir, called, at: JSON.stringify([bucket, dir, called]), same: PL.same(bucket, dir, called) };
}
/** Says where it will be, and looks soon whether something is there already. */
function showBecomes() {
  const e = $("#becomes", dlg);
  if (!e) return;
  const to = placeTo(new FormData($("form", dlg)));
  e.innerHTML = to.same ? '<span class="help">It is here now. Choose another folder or bucket.</span>' : `<span class="help">Will be in</span> <code>${esc(plain(`s3://${to.bucket}/${to.dir}${to.called}`))}</code>`;
  if (PL.seen?.at === to.at) return;
  clearTimeout(PL.later); PL.turn = null; put("placeclash", "");
  if (!to.same) PL.later = setTimeout(() => lookThere(to), 250);
}
/** Which of the files have a file of their name at the new place. Of very many only the first are looked at: then the answer is "at least". */
async function lookThere(to) {
  const mine = PL.turn = {}, over = () => PL.turn !== mine || !$("#placeclash", dlg), MOST = 2000;
  try {
    if (!PL.sources) {
      // (the files in the folders are asked for once)
      const all = [...PL.keys]; let whole = true;
      for (const prefix of PL.folders) for (let after = ""; ;) { if (all.length >= MOST) { whole = false; break } const r = await askFiles("list", { bucket: PL.bucket, prefix, flat: true, after }); all.push(...r.files.map(f => f.key)); if (over()) return; if (!r.next) break; after = r.next }
      PL.sources = { all: all.slice(0, Math.max(MOST, PL.keys.length)), whole };
    }
    const { all, whole } = PL.sources, parts = PL.parts(to), there = [], goal = k => { const t = parts.find(t => t.prefix ? k.startsWith(t.prefix) : t.keys.includes(k)); return t.to + k.slice(t.base.length) }, goals = all.map(goal);
    for (let i = 0; i < goals.length; i += 1000) { there.push(...(await askFiles("there", { bucket: to.bucket, keys: goals.slice(i, i + 1000) })).keys); if (over()) return }
    PL.seen = { at: to.at, all: there, n: all.length, whole };
  } catch { return } // (it is only a hint: the server looks at each file itself)
  showClash();
}
function showClash() {
  const s = PL.seen, over = $("[name=over]", dlg);
  if (!s || !over) return;
  const n = s.all.length, some = s.all.slice(0, 3).map(k => esc(plain(fileName(k)))).join(", ");
  put("placeclash", !n ? "" : alert(`<b>${s.whole ? "" : "At least "}${s.n === 1 ? "A file of this name is" : `${num(n)} of ${many(s.n, "file")} ${n === 1 ? "is" : "are"}`} there already.</b> ${over.checked ? n === 1 ? "It is replaced." : "They are replaced." : n === s.n && s.whole ? `Nothing would be ${PL.word === "Move" ? "moved" : "copied"}.` : n === 1 ? "It is skipped." : "They are skipped."}${s.n > 1 ? `<br><span class="help">${some}${n > 3 ? ` and ${num(n - 3)} more` : ""}</span>` : ""}`, "warn"));
}
document.addEventListener("input", e => { if (e.target.closest?.("dialog form") && $("#becomes", dlg)) { showBecomes(); if (e.target.name === "name") { clearTimeout(PL.typed); PL.typed = setTimeout(() => showTyped(e.target.value), 300) } } });
/** The list of folders follows what is typed: the folders in the last whole part of it, of which the rest is a beginning. */
function showTyped(text) { const t = text.replace(/^\/+/, ""); if ($("#places", dlg)) showPlaces($("[name=to]", dlg).value, t.slice(0, t.lastIndexOf("/") + 1), t.slice(t.lastIndexOf("/") + 1)).catch(() => {}) }
/** The folders to choose from: `at` is the one whose folders are shown, of those only the ones that begin with `begin`. */
async function showPlaces(bucket, at, begin = "") {
  const box = $("#places", dlg);
  if (!box) return;
  const turn = box.turn = {}, r = await askFiles("list", { bucket, prefix: at + begin });
  if (box.turn !== turn || !box.isConnected) return;
  const held = box.contains(document.activeElement) || $("#placepath", dlg).contains(document.activeElement), arg = p => JSON.stringify([bucket, p]), parts = at.split("/").slice(0, -1);
  const crumbs = [[bucket, ""], ...parts.map((p, i) => [p, parts.slice(0, i + 1).map(p => p + "/").join("")])];
  put("placepath", `${sign("buckets")}${crumbs.map(([t, p], i) => i === crumbs.length - 1 ? `<b class="cut">${esc(plain(t) || "/")}</b>` : btn("placein", esc(plain(t) || "/"), "", arg(p))).join('<span class="help" aria-hidden="true">/</span>')}`);
  // (a folder that is moved can't go into itself)
  const own = f => PL.word === "Move" && bucket === PL.bucket && PL.folders.some(p => f.startsWith(p)), all = r.folders.filter(f => !own(f));
  box.innerHTML = all.map(f => btn("placein", `${FOLDER_SIGN()}<span class="cut">${esc(plain(f.slice(at.length)))}</span>${sign("next")}`, "", arg(f))).join("") + (r.next ? '<p class="help">There are more. Type how the name begins.</p>' : "") || `<p class="help">${begin ? `No folder begins with <b>${esc(plain(at + begin))}</b>. It will be made.` : at ? "No folders in here. Type a name after it to make one." : "There are no folders. Type a name to make one."}</p>`;
  if (held && document.activeElement === document.body) ($("button", box) || $("[name=name]", dlg)).focus({ preventScroll: true });
}
function askDelete(keys, folders) {
  const bucket = F.bucket, all = [...folders, ...keys], text = samples10(all), kept = F.keeps === "on";
  const end = kept ? "Older versions stay, and what is deleted can be brought back." : "This can't be undone.";
  const go = () => {
    const w = { n: 0, text: () => `${many(w.n, "file")} deleted${w.over ? w.stop ? ". Stopped" : "" : " so far"}.` }, left = [...folders];
    // (a few at a time, as each waits for the disk)
    workOn(w, async () => {
      if (keys.length) { w.n += (await askFiles("remove", { bucket, keys: keys.splice(0, 200) })).n; return keys.length + left.length }
      const { files } = await askFiles("list", { bucket, prefix: left[0], flat: true });
      if (files.length) w.n += (await askFiles("remove", { bucket, keys: files.map(f => f.key) })).n; else left.shift();
      return left.length;
    }).catch(e => say(e.message));
  };
  if (folders.length) sure("Delete these?", `Everything in ${folders.length === 1 ? "this folder" : "these folders"} is deleted too. ${end}</p>${text}<p>`, bucket, "Delete", go);
  else ask(`Delete ${many(keys.length, "file")}?`, `${text}<p>${end}</p>`, "Delete", go, "danger");
}
const pickedFolders = () => [...F.picked].filter(k => F.list.folders.includes(k)), pickedKeys = () => [...F.picked].filter(k => !F.list.folders.includes(k));
async function fetchZip(keys, folders) {
  const r = await askFiles("zip", { bucket: F.bucket, base: listBase(), keys, folders });
  fetchFrom(`/file?zip=${r.id}&${asMe()}`); say(`A zip with ${many(r.n, "file")}, ${size(r.size)}.`);
}
const fetchFrom = url => { const a = document.createElement("a"); a.href = url; a.download = ""; a.click() };

// ---- links ----
const LINK_TIMES = [[900, "15 minutes"], [3600, "1 hour"], [86400, "1 day"], [604800, "7 days"]];
/** A link to a file, or with `stores` one that takes a file from whoever has it. */
async function askLink(key, stores) {
  const bucket = F.bucket, all = await askS3Keys("list").catch(e => { throw e.code === 13 ? new Refused("Links are signed with a key, and your user may not see keys. Someone with the role root or userAdminAnyDatabase can make links.", 0) : e });
  const keys = all.keys.filter(k => s3KeyOpen(k) && grKeys(k, bucket, stores ? "upload" : "read", stores ? F.folder : key));
  const functions = stores ? [] : await fnOn();
  if (!keys.length) return ask("A link needs a key", `<p>A link is signed with a key that may ${stores ? "store files in" : "read"} ${esc(bucket)}, and there is none. Make one in the tab Keys.</p>`, "Go to Keys", () => { FILE_ACTS.ftab("keys") });
  ask(stores ? "Link for uploading" : "Link to this file", `<p>${stores ? "Whoever has the link can store one file under this name, without a sign-in, until it ends. If there is one already, it is replaced." : "Whoever has the link can get the file, without a sign-in, until it ends."}</p>${stores ? `<label>Name of the file, with its folder<input name="key" value="${esc(F.folder)}" autocomplete="off" spellcheck="false" required></label>` : ""}<label>Holds for<select name="seconds">${LINK_TIMES.map(([s, t]) => `<option value="${s}" ${s === 3600 ? "selected" : ""}>${t}</option>`).join("")}</select></label><label>Signed with key<select name="id">${keys.map(k => `<option value="${esc(k.id)}">${esc(plain(k.label || k.id))}${k.from?.length ? " (only from some addresses)" : ""}</option>`).join("")}</select><span class="help">The link ends at once if this key is stopped, renewed or deleted.</span></label>${functions.length ? `<label>Changed by<select name="function"><option value="">Nothing: the file as it is</option>${functions.map(f => `<option>${esc(f.name)}</option>`).join("")}</select><span class="help">A function changes the file each time that the link is opened.</span></label>` : ""}`, "Make link", async f => {
    const name = stores ? f.get("key").trim() : key;
    if (stores && (!name || name.endsWith("/"))) throw Error("Give the file a name.");
    const url = s3Url(), r = await askFiles("link", { bucket, key: name, id: f.get("id"), seconds: +f.get("seconds"), host: url.replace(/^https?:\/\//, ""), stores, function: f.get("function") || "" }), link = url + r.link;
    ask("The link", `<p>It holds for ${LINK_TIMES.find(t => t[0] === +f.get("seconds"))[1]}.</p>${copy(link)}${stores ? `<section><h3>In a terminal</h3>${copy(`curl -T photo.jpg ${sh(link)}`)}</section><p class="help">A web page sends the file with the method PUT. It needs a rule for its address first (CORS), in the settings of the bucket.</p>` : ""}`, "Close", () => {});
    $(".end [data-act=cancel]", dlg).remove();
  });
}

const ONE_FILE_ACTS = {
  file: (key, tr) => openFile(key, tr?.dataset.key ? tr : null),
  bigfile: key => openLarge(key),
  largeinfo: key => { dlg.close(); return openFile(key) },
  getfile: key => fetchFrom(fileUrl(key)),
  describe: async key => { F.file = (await askFiles("card", { bucket: F.bucket, key })).file; editFile() },
  sidemenu: (key, b) => fileMenu([["edit", "Rename", "renameone", key], ["move", "Move", "movefile", key], ["copy", "Copy", "copyfile", key], ["text", "Change details", "editfile"], null, ["trash", "Delete", "delfile", key, { danger: true }]], b),
  lookas: (a, b) => { const box = b.closest(".look"); $$("[data-act=lookas]", box).forEach(x => x.setAttribute("aria-pressed", x === b)); $(".csv", box).hidden = a !== "csv"; $(".code", box).parentNode.hidden = a === "csv" },
  placebucket: bucket => { $("[name=name]", dlg).value = ""; showBecomes(); return showPlaces(bucket, "") }, placeover: () => showClash(),
  undowork: () => F.work.back(), overwork: () => F.work.again(),
  openwork: () => { const [bucket, folder] = F.work.at; F.work = null; put("work", ""); return openAt(bucket, folder) },
  placein: a => { const [bucket, at] = JSON.parse(a); $("[name=name]", dlg).value = at; showBecomes(); return showPlaces(bucket, at) },
  gonefile: (key, tr) => openGone(key, tr?.dataset.key ? tr : null),
  oldfile: a => { const [key, version] = JSON.parse(a); return openFile(key, null, version) },
  moreolds: a => loadOlds(...JSON.parse(a)),
  goners: () => { closeSide(); const gone = !F.gone; openFolder(F.folder); F.gone = gone; return newFolder() },
  bringback: async a => { const [key, version] = JSON.parse(a); await askFiles("bringBack", { bucket: F.bucket, key, version }); await newFolder(); say("It is the file now. What was there before is an older version."); await openFile(key) },
  endversion: a => { const [key, version] = JSON.parse(a); return lkEndVersion(key, version) },
  undelete: async key => { const r = await askFiles("undelete", { bucket: F.bucket, keys: [key] }); closeSide(); await newFolder(); say(r.n ? "The file is there again." : "There is nothing to bring back: it is there already, or no version of it is left.") },
  undeletes: () => {
    const bucket = F.bucket, keys = [...F.picked], w = { n: 0, text: () => `${many(w.n, "file")} brought back${w.over ? w.stop ? ". Stopped" : "" : " so far"}.` };
    return workOn(w, async () => { w.n += (await askFiles("undelete", { bucket, keys: keys.splice(0, 50) })).n; return keys.length });
  },
  astext: a => { const [key, version, bytes, id] = JSON.parse(a); return loadText(key, version, bytes, id) },
  editfile: editFile,
  addpair: (kind, b) => b.parentNode.insertAdjacentHTML("beforebegin", pairRow(kind)),
  movefile: key => askPlace([key], [], true), copyfile: key => askPlace([key], [], false),
  movefiles: () => askPlace(pickedKeys(), pickedFolders(), true), copyfiles: () => askPlace(pickedKeys(), pickedFolders(), false),
  delfile: key => { const kept = F.keeps === "on"; ask("Delete this file?", `<pre>${esc(plain(key))}</pre><p>${kept ? "Its versions stay, and it can be brought back." : "This can't be undone."}</p>`, "Delete file", async () => { const r = await askFiles("remove", { bucket: F.bucket, keys: [key] }); F.picked.delete(key); closeSide(); await newFolder(); bucketChanged(); say(r.n ? "File deleted." : "It had been deleted already.") }, "danger") },
  movefolder: key => askPlace([], [key], true), copyfolder: key => askPlace([], [key], false), delfolder: key => askDelete([], [key]),
  zipfolder: key => fetchZip([], [key]),
  delfiles: () => askDelete(pickedKeys(), pickedFolders()),
  zipfiles: async () => {
    const keys = pickedKeys(), folders = pickedFolders();
    if (keys.length === 1 && !folders.length) return fetchFrom(fileUrl(keys[0]));
    return fetchZip(keys, folders);
  },
  stopwork: () => { F.work.stop = true }, clearwork: () => { F.work = null; put("work", "") },
  filelink: key => askLink(key, false), uplink: () => askLink("", true),
};

"use strict";
// What the tab "Files" of a bucket looks like: folders and files as a list or as tiles, filters, choosing several, menus, keys and dragging.
// What is done with files is in file.js and upload.js, and files.js has the state, F. Loaded before app.js, which has the pieces that all
// pages are made of; nothing here runs before that has.

// ---- signs and kinds ----
const FILE_SIGNS = {
  film: '<rect x="3" y="5" width="13" height="14" rx="2"/><path d="M16 10l5-3v10l-5-3z"/>', sound: '<path d="M9 18V5l11-2v13"/><circle cx="6.5" cy="18" r="2.5"/><circle cx="17.5" cy="16" r="2.5"/>',
  text: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5M9 13h6M9 17h4"/>', code: '<path d="M8 7l-5 5 5 5M16 7l5 5-5 5M13.5 5l-3 14"/>', sheet: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 10h18M3 15h18M10 10v10"/>',
  archive: '<rect x="3" y="4" width="18" height="5" rx="1.5"/><path d="M5 9v9a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V9M10 13h4"/>', download: '<path d="M12 4v11M7.5 11l4.5 4.5 4.5-4.5M4.5 20h15"/>', upload: '<path d="M12 16V5M7.5 9L12 4.5 16.5 9M4.5 20h15"/>',
  link: '<path d="M10 14a4.5 4.5 0 0 0 6.4 0l3-3A4.5 4.5 0 0 0 13 4.6l-1 1M14 10a4.5 4.5 0 0 0-6.4 0l-3 3A4.5 4.5 0 0 0 11 19.4l1-1"/>', dots: '<path d="M5 12h.01M12 12h.01M19 12h.01" stroke-width="2.8"/>', trash: '<path d="M4 7h16M9.5 7V4.5h5V7M6 7l1 12.5a1.5 1.5 0 0 0 1.5 1.5h7a1.5 1.5 0 0 0 1.5-1.5L18 7M10 11v6M14 11v6"/>',
  move: '<path d="M3 7a2 2 0 0 1 2-2h4l2.5 3H19a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM9 13.5h6M12.5 11l2.5 2.5-2.5 2.5"/>', rename: '<path d="M4 20l1-4.5L16 4.5a2.1 2.1 0 0 1 3 0l.5.5a2.1 2.1 0 0 1 0 3L8.5 19z"/>', duplicate: '<rect x="8" y="8" width="13" height="13" rx="2"/><path d="M16 8V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h3"/>', list: '<path d="M8 6h13M8 12h13M8 18h13M3.5 6h.01M3.5 12h.01M3.5 18h.01"/>',
  grid: '<rect x="3.5" y="3.5" width="7" height="7" rx="1.5"/><rect x="13.5" y="3.5" width="7" height="7" rx="1.5"/><rect x="3.5" y="13.5" width="7" height="7" rx="1.5"/><rect x="13.5" y="13.5" width="7" height="7" rx="1.5"/>', refresh: '<path d="M20 11a8 8 0 0 0-14.3-4L3.5 9.5M3.5 4.5v5h5M4 13a8 8 0 0 0 14.3 4l2.2-2.5M20.5 19.5v-5h-5"/>',
  eye: '<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z"/><circle cx="12" cy="12" r="3"/>', expand: '<path d="M14 4h6v6M20 4l-7 7M10 20H4v-6M4 20l7-7"/>', details: '<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="17" r="2"/>', plus: '<path d="M12 5v14M5 12h14"/>',
  newfolder: '<path d="M3 7a2 2 0 0 1 2-2h4l2.5 3H19a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM12 11v5M9.5 13.5h5"/>', back: '<path d="M15 6l-6 6 6 6"/>', down: '<path d="M6 9.5l6 6 6-6"/>', up: '<path d="M6 14.5l6-6 6 6"/>', restore: '<path d="M4 9h10a6 6 0 0 1 0 12h-3M8 4.5L3.5 9 8 13.5"/>', cross: '<path d="M6 6l12 12M18 6L6 18"/>',
};
const fsign = k => FILE_SIGNS[k] ? `<svg class="s" viewBox="0 0 24 24" aria-hidden="true">${FILE_SIGNS[k]}</svg>` : sign(k);
/** A button with a sign alone. Its name is read out, and shown when the pointer rests on it. */
const signBtn = (act, k, name, arg = "", cls = "", more = "") => `<button type="button" class="only tipped ${cls}" data-act="${act}" data-arg="${esc(arg)}" aria-label="${esc(name)}" data-tip="${esc(name)}" ${more}>${fsign(k)}</button>`;

/** How a file is called and which sign it has: [sign, words]. Programs often send no type, and then its name tells. */
const NAMED_TYPES = { "application/pdf": "PDF", "application/json": "JSON", "application/zip": "ZIP archive", "application/gzip": "GZIP archive", "image/svg+xml": "SVG image", "text/plain": "Text", "text/csv": "CSV", "text/html": "HTML", "text/css": "CSS", "text/markdown": "Markdown", "text/javascript": "JavaScript", "application/javascript": "JavaScript", "application/xml": "XML", "text/xml": "XML", "video/quicktime": "QuickTime video", "audio/mpeg": "MP3 audio" };
const ENDS = [["image", /^(png|jpe?g|gif|webp|avif|bmp|ico|svg|tiff?|heic)$/, "image"], ["film", /^(mp4|m4v|mov|webm|mkv|avi|mpe?g|ogv)$/, "video"], ["sound", /^(mp3|m4a|aac|ogg|oga|opus|wav|flac|weba)$/, "audio"], ["pdf", /^pdf$/, ""], ["sheet", /^(csv|tsv|xlsx?|ods|parquet)$/, ""], ["archive", /^(zip|gz|tar|tgz|7z|rar|zst|bz2|xz)$/, "archive"],
  ["code", /^(json|jsonl|ndjson|geojson|xml|html?|css|m?js|ts|sql|ya?ml|toml|sh|py|rs|go|java|c|h)$/, ""], ["text", /^(txt|md|markdown|log|ini|conf|cfg|env|srt|docx?|odt|rtf)$/, ""]];
function kindOfFile(f) {
  const type = f.type.split(";")[0].trim().toLowerCase(), end = /\.([^./]{1,8})$/.exec(f.key)?.[1].toLowerCase() || "", unknown = !type || /\/octet-stream$/.test(type);
  const [k, , word] = (!unknown && (type.startsWith("image/") ? ENDS[0] : type.startsWith("video/") ? ENDS[1] : type.startsWith("audio/") ? ENDS[2] : type === "application/pdf" ? ENDS[3] : /csv|spreadsheet|excel/.test(type) ? ENDS[4] : /zip|x-tar|compressed|zstd/.test(type) ? ENDS[5] : /json|xml|html|css|javascript|yaml|sql/.test(type) ? ENDS[6] : type.startsWith("text/") ? ENDS[7] : null)) || unknown && ENDS.find(e => e[1].test(end)) || ["file", null, "file"];
  const sub = type.split("/")[1]?.replace(/^x-|^vnd\./, "") || "";
  return [k, NAMED_TYPES[type] || (unknown ? end ? `${end.toUpperCase()}${word ? " " + word : ""}` : "File" : word && k !== "file" ? `${sub.replace("jpeg", "jpg").toUpperCase()} ${word}` : f.type)];
}
/** Pictures up to this size are shown small beside their names, and up to the second as tiles: each comes whole from the server. */
const THUMBS = [1e6, 6e6];
const fileSign = (f, large) => { const [k] = kindOfFile(f); return `<span class="kind k-${k}">${f.view === "image" && Number(f.size) && Number(f.size) <= THUMBS[+!!large] && !F.gone ? `<img class="thumb" src="${esc(viewUrl(f.key, "", 1))}" alt="" loading="lazy" decoding="async" draggable="false">` : ""}${fsign(k === "pdf" ? "text" : k)}</span>` };
const FOLDER_SIGN = () => `<span class="kind k-folder">${fsign("files")}</span>`;
// a picture that can't be shown gives way to its sign (an event of this kind doesn't rise, so it is caught on its way down)
document.addEventListener("error", e => { if (e.target.matches?.("img.thumb")) e.target.remove() }, true);

/** Which file the panel shows, for those who can't see it. */
function markOpen(key) { for (const r of $$("#fblist [data-key]")) { const on = r.dataset.key === key; r.classList.toggle("on", on); if (on) r.setAttribute("aria-current", "true"); else r.removeAttribute("aria-current") } }
new MutationObserver(() => { if (!side.hidden) return; markOpen(null); if (side.key && document.activeElement === document.body) rowOf(side.key)?.focus({ preventScroll: true }) }).observe(document.querySelector("#side"), { attributeFilter: ["hidden"] });
const stamp = d => d.toLocaleString("en-GB", { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit" });
const lately = d => Date.now() - d < 864e5 && Date.now() >= d ? Date.now() - d < 6e4 ? "just now" : since(d) : stamp(d);

// ---- the parts of the page ----
/** `view`: list or tiles. `from`: the entry where a choice of several began. `at`: the one that the key Tab leads to. */
const FB = { view: "list", from: null, at: null, typing: 0 };
try { if (localStorage.getItem("files-view") === "tiles") FB.view = "tiles" } catch { }
/** Some programs, and the button "New folder", store an empty file with the name of the folder, so that it is there without files. */
const isMark = f => f.key.endsWith("/") && !Number(f.size);
const listed = () => F.list ? F.list.files.filter(f => !isMark(f)) : [];
const fileOf = key => F.list?.files.find(f => f.key === key);

/** The buttons at the right of the page's head. */
const filesRight = () => F.writes ? btn("newfolder", `${fsign("newfolder")}New folder`, "signed") + `<span class="split">${btn("upload", `${fsign("upload")}Upload files`, "main signed")}<button type="button" class="main only" data-act="upmenu" aria-haspopup="menu" aria-label="More ways to upload">${fsign("down")}</button></span>` : "";
function bucketPage() {
  return `${F.writes ? "" : alert(`Your user may see files, but not change them. ${WHO_GIVES}`, "info")}<div class="fb" id="fb" data-bucket="${esc(F.bucket)}">
<div id="fbtools" class="fbtools">${fileTools()}</div>
<section class="fbcard" aria-label="Files"><div class="fbtop"><nav class="path" id="fbpath" aria-label="Folder">${filePath()}</nav><div id="picked">${pickedBar()}</div></div><div id="fblist">${fileList()}</div><div id="fbdrop" aria-hidden="true">${dropNote()}</div></section></div>`;
}
const dropNote = () => `<div>${fsign("upload")}<b>Drop to upload</b><span>to ${esc(plain(`${F.bucket}/${F.folder}`))}</span></div>`;
/** What is listed, in numbers. */
function summary() {
  if (!F.list) return "";
  const files = listed(), n = files.length + F.list.folders.length, bytes = files.reduce((s, f) => s + Number(f.size || 0), 0), paged = F.list.next || F.from.length;
  return n ? `${n === 1 ? "1 entry" : `${num(n)} entries`}${paged ? ` on page ${F.from.length + 1}` : ""}${bytes ? `, ${size(bytes)}` : ""}` : "";
}
function filePath() {
  const parts = F.folder.split("/").slice(0, -1), sum = `<span class="help sum" role="status">${summary()}</span>`;
  if (F.find && !F.gone) {
    const n = listed().length, set = [F.find.text && `for “${esc(plain(F.find.text))}”`, ...Object.entries(FILTERS).map(([t, f]) => { const x = f(F.find); return x && `<span class="help">${t.toLowerCase()}</span> ${esc(x)}` })].filter(Boolean).join(", ");
    const scope = F.folder ? `<div class="seg" role="group" aria-label="Where to look">${[["", "Whole bucket"], ["1", "This folder"]].map(([k, t]) => `<button type="button" data-act="scope" data-arg="${k}" aria-pressed="${(F.find.here || "") === k}">${t}</button>`).join("")}</div>` : "";
    return `${fsign("search")}<b class="results" role="status">${!F.list ? "Looking" : `${num(n)}${F.list.next ? " or more" : ""} ${n === 1 ? "result" : "results"}`} <span>${set}</span></b><span class="end2">${scope}</span>`;
  }
  const all = [F.bucket, ...parts].map((p, i) => [plain(p) || "/", parts.slice(0, i).map(p => p + "/").join("")]), last = all.length - 1;
  // (of a deep path only the ends are shown, and the rest is in a menu)
  const shown = all.map(([t, to], i) => i === last ? `<b title="${esc(t)}">${esc(t)}</b>` : last > 4 && i > 0 && i < last - 1 ? i === 1 ? `<button type="button" data-act="pathmenu" aria-haspopup="menu" aria-label="Folders between">…</button>` : "" : `<a href="${esc(placeUrl(F.bucket, to))}" data-act="folder" data-arg="${esc(to)}" data-drop="${esc(to)}" title="${esc(t)}">${esc(t)}</a>`).filter(Boolean);
  return `${fsign("buckets")}${shown.join(`<span class="help" aria-hidden="true">/</span>`)}${signBtn("copy", "duplicate", "Copy S3 address", `s3://${F.bucket}/${F.folder}`, "ghost")}${sum}`;
}

// ---- filters ----
const FILE_KINDS = { image: "Images", film: "Films", sound: "Sound", pdf: "PDF", text: "Text and data", office: "Office documents", archive: "Archives" };
/** What a filter is set to, in words, or nothing. */
const FILTERS = {
  Kind: w => FILE_KINDS[w.kind],
  Size: w => w.least && w.most ? `${w.least} to ${w.most} MB` : w.least ? `over ${w.least} MB` : w.most ? `up to ${w.most} MB` : "",
  Stored: w => { const d = s => day(new Date(s + "T00:00")); return w.since && w.until ? `${d(w.since)} to ${d(w.until)}` : w.since ? `since ${d(w.since)}` : w.until ? `until ${d(w.until)}` : "" },
};
const isoDay = d => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
function fileTools() {
  const w = F.find || {}, views = `<div class="seg" role="group" aria-label="Show as">${[["list", "List"], ["tiles", "Tiles"]].map(([k, t]) => `<button type="button" class="tipped" data-act="fview" data-arg="${k}" aria-pressed="${FB.view === k}" aria-label="${t}" data-tip="${t}">${fsign(k === "tiles" ? "grid" : k)}</button>`).join("")}</div>`;
  const right = `<div class="row end">${F.keeps || F.gone ? `<button type="button" class="signed toggle" data-act="goners" aria-pressed="${F.gone}" title="Deleted files">${fsign("trash")}Deleted files</button>` : ""}${signBtn("refiles", "refresh", "Refresh")}${F.gone ? "" : views}${signBtn("toolmenu", "dots", "More", "", "narrow", 'aria-haspopup="menu"')}</div>`;
  if (F.gone) return `<p class="help">Files that were deleted ${F.folder ? "from this folder and those in it" : "from this bucket"}, of which older versions are kept.</p>${right}`;
  const field = (name, t, more) => `<label>${t}<input name="${name}" value="${esc(w[name] || "")}" autocomplete="off" ${more}></label>`;
  const chip = (t, body) => { const set = FILTERS[t](w); return `<details class="chip ${set ? "set" : ""}" name="filter"><summary>${set ? "" : fsign("plus")}<span>${t}</span>${set ? `<b>${esc(set)}</b>` : ""}</summary><div class="pop">${body}</div></details>` };
  const quick = (t, more) => `<button type="button" aria-pressed="${Object.entries(more).every(([k, v]) => (w[k] || "") === v)}" data-act="quick" data-arg="${esc(JSON.stringify(more))}">${t}</button>`, ago = n => isoDay(new Date(Date.now() - n * 864e5)), use = '<button class="main">Apply</button>';
  return `<form class="find files fbfind" data-form="filefind"><label class="with seekfile">${fsign("search")}<input name="text" value="${esc(w.text || "")}" placeholder="Find by name in this bucket" aria-label="Part of the name" autocomplete="off" spellcheck="false" enterkeyhint="search"><kbd>/</kbd>${w.text ? signBtn("notext", "cross", "Clear the name", "", "ghost") : ""}</label>
${chip("Kind", `<div class="picks" role="radiogroup" aria-label="Kind">${[["", "Any kind"], ...Object.entries(FILE_KINDS)].map(([k, t]) => `<label><input type="radio" name="kind" value="${k}" ${(w.kind || "") === k ? "checked" : ""}>${t}</label>`).join("")}</div>`)}
${chip("Size", `<div class="quick">${quick("Up to 1 MB", { least: "", most: "1" })}${quick("Over 10 MB", { least: "10", most: "" })}${quick("Over 100 MB", { least: "100", most: "" })}</div><div class="pair">${field("least", "At least, in MB", 'inputmode="decimal" placeholder="0"')}${field("most", "At most, in MB", 'inputmode="decimal" placeholder="Any"')}</div>${use}`)}
${chip("Stored", `<div class="quick">${quick("Today", { since: ago(0), until: "" })}${quick("Last 7 days", { since: ago(6), until: "" })}${quick("Last 30 days", { since: ago(29), until: "" })}</div><div class="pair">${field("since", "Since", 'type="date"')}${field("until", "Until", 'type="date"')}</div>${use}`)}
<input type="hidden" name="here" value="${w.here || ""}">${w.text || w.kind || w.least || w.most || w.since || w.until || !F.list?.folders.length && !F.deep ? "" : `<button type="button" class="chip deep ${F.deep ? "set" : ""}" data-act="deep" aria-pressed="${F.deep}">Include subfolders</button>`}
<button class="hidden" tabindex="-1">Find</button>${F.find ? btn("allfiles", "Clear all", "ghost") : ""}<p class="err" role="alert" hidden></p></form>${right}`;
}

// ---- the list ----
/** The head of a column that files can be sorted by. */
const sorter = (by, t) => btn("sortfiles", `${t}${F.sort === by ? F.down ? " ↓" : " ↑" : ""}`, "link", by);
const sorted = by => F.sort === by ? `aria-sort="${F.down ? "descending" : "ascending"}"` : "";
// (one entry of the list is in the order of the key Tab, and the arrow keys lead to the others: X chooses, Shift F10 opens the menu)
const pickBox = (key, name) => `<label class="hit"><input type="checkbox" tabindex="-1" data-act="pickfile" data-arg="${esc(key)}" aria-label="Select ${esc(plain(name))}" ${F.picked.has(key) ? "checked" : ""}></label>`;
const moreBtn = (key, name) => signBtn("filemenu", "dots", "More", key, "ghost", `tabindex="-1" aria-haspopup="menu"`).replace('aria-label="More"', `aria-label="More for ${esc(plain(name))}"`);
/** All that is shown, folders first: [key, name, file, or null for a folder]. */
const entries = () => { const base = listBase(); return [...F.list.folders.map(f => [f, f.slice(base.length), null]), ...listed().map(f => [f.key, f.key.slice(base.length) || "(the folder itself)", f])] };
/** A name, with the folders before it paler. */
const nameOfEntry = (key, name, f) => f ? `<span class="nm">${nameHtml(name)}</span>` : `<a class="nm" tabindex="-1" draggable="false" href="${esc(placeUrl(F.bucket, key))}">${nameHtml(name)}</a>`;
const nameHtml = name => { const at = name.lastIndexOf("/", name.length - 2) + 1; return at ? `<span class="help">${esc(plain(name.slice(0, at)))}</span>${esc(plain(name.slice(at)))}` : esc(plain(name)) };
const actOf = f => !f ? "folder" : F.gone ? "gonefile" : "file";
const rowHead = (key, f, cls = "") => `class="${cls}${F.picked.has(key) ? " picked" : ""}" data-key="${esc(key)}" data-act="${actOf(f)}" data-arg="${esc(key)}" tabindex="${key === FB.at ? 0 : -1}" aria-selected="${F.picked.has(key)}" ${F.writes && !F.gone ? 'draggable="true"' : ""} ${f ? "" : `data-drop="${esc(key)}"`}`;
function fileList() {
  if (F.wrong) return `<div class="fbnote">${alert(esc(F.wrong))}</div>`;
  if (!F.list) return `<div class="fbwait" aria-label="Loading">${"<i></i>".repeat(6)}</div>`;
  const { next, early } = F.list, all = entries(), n = all.length, paged = next || F.from.length, deep = btn("deep", "Include subfolders", "link");
  if (!all.some(e => e[0] === FB.at)) FB.at = all[0]?.[0];
  const notes = `${early ? `<div class="fbnote">${alert("There are very many files here, and not all have been looked at yet. Search on for the rest.", "info")}</div>` : ""}${F.deep && !F.find && !F.gone ? `<p class="help fbnote">All files ${F.folder ? "in this folder and those in it" : "of the bucket"}, in this order.</p>` : ""}${paged && !finding() && (F.sort !== "name" || F.down) ? `<p class="help fbnote">Only this page is in this order. ${deep} to have all files in it.</p>` : ""}`;
  const pages = paged ? `<div class="row"><button type="button" class="small" data-act="filepage" data-arg="-1" ${F.from.length ? "" : "disabled"}>Previous</button><button type="button" class="small" data-act="filepage" data-arg="1" ${next ? "" : "disabled"}>${early ? "Search on" : "Next"}</button></div>` : "";
  const foot = n && !F.gone || pages ? `<div class="fbfoot"><span class="help keyhints">${n ? "<kbd>Space</kbd> preview <kbd>X</kbd> select <kbd>F2</kbd> rename <kbd>/</kbd> find" : ""}</span>${pages}</div>` : "";
  return notes + (!n || F.gone ? "" : orderBar(all)) + (!n ? noFiles() : FB.view === "tiles" && !F.gone ? fileTiles(all) : fileTable(all)) + foot;
}
const pickAll = all => `<label class="hit"><input type="checkbox" data-act="pickall" aria-label="Select all" ${all.every(([k]) => F.picked.has(k)) ? "checked" : ""}></label>`;
/** The order, and choosing all, where no head of a table has them: above tiles, and on a phone. */
const orderBar = all => `<div class="fborder ${FB.view === "tiles" ? "" : "narrow"}">${pickAll(all)}<span class="help">Sorted by</span>${[["name", "Name"], ["size", "Size"], ["time", "Stored"]].map(([k, t]) => sorter(k, t).replace("<button", `<button aria-pressed="${F.sort === k}"`)).join("")}</div>`;
function fileTable(all) {
  const row = ([key, name, f]) => {
    const what = f && !F.gone && kindOfFile(f)[1];
    return `<tr ${rowHead(key, f)}><td class="box">${pickBox(key, name)}</td><td class="cut" title="${esc(plain(key))}" data-sub="${!f ? "Folder" : F.gone ? `Deleted ${esc(lately(f.at))}` : `${size(f.size)} · ${esc(lately(f.at))}`}"><span class="entry">${f ? fileSign(f) : FOLDER_SIGN()}${nameOfEntry(key, name, f)}</span></td>${F.gone ? "" : `<td class="what ${f ? "" : "help"}" title="${f ? esc(f.type) : ""}">${f ? esc(plain(what)) : "Folder"}</td><td class="n">${f ? size(f.size) : '<span class="help">–</span>'}</td>`}<td class="nowrap when" ${f ? `title="${esc(f.at.toLocaleString("en-GB"))}"` : ""}>${f ? lately(f.at) : '<span class="help">–</span>'}</td><td class="acts2">${F.gone ? F.writes ? signBtn("undelete", "restore", "Bring back", key, "ghost", 'tabindex="-1"') : "" : `${f ? signBtn("getfile", "download", "Download", key, "ghost quiet", 'tabindex="-1"') : ""}${moreBtn(key, name)}`}</td></tr>`;
  };
  return `<table class="fbtable" role="grid" aria-multiselectable="true"><thead><tr><th class="box">${pickAll(all)}</th>${F.gone ? "<th>Name</th><th>Deleted</th>" : `<th ${sorted("name")}>${sorter("name", "Name")}</th><th class="what">Type</th><th class="n" ${sorted("size")}>${sorter("size", "Size")}</th><th class="when" ${sorted("time")}>${sorter("time", "Stored")}</th>`}<th class="acts2"><span class="hidden">Actions</span></th></tr></thead><tbody>${all.map(row).join("")}</tbody></table>`;
}
function fileTiles(all) {
  const folders = all.filter(e => !e[2]), files = all.filter(e => e[2]), title = (k, n, f) => `<span class="name" title="${esc(plain(n))}">${nameOfEntry(k, n, f)}</span>`, tile = (k, n, f, cls, html) => `<div role="row" ${rowHead(k, f, cls)}><div role="gridcell">${pickBox(k, n)}${html}${moreBtn(k, n)}</div></div>`;
  return `<div role="grid" aria-multiselectable="true" aria-label="Files">${folders.length ? `<div class="tilesof folders" role="rowgroup">${folders.map(([k, n]) => tile(k, n, null, "ftile dir", FOLDER_SIGN() + title(k, n))).join("")}</div>` : ""}
${files.length ? `<div class="tilesof" role="rowgroup">${files.map(([k, n, f]) => tile(k, n, f, "ftile", `<div class="face2">${fileSign(f, true)}</div><div class="under">${title(k, n, f)}<span class="help">${size(f.size)} · ${lately(f.at)}</span></div>`)).join("")}</div>` : ""}</div>`;
}
function noFiles() {
  const box = (k, t, help, more = "", cls = "") => `<div class="fbnone ${cls}"><span class="ring">${fsign(k)}</span><h2>${t}</h2><p class="help">${help}</p>${more ? `<div class="row">${more}</div>` : ""}</div>`;
  if (F.gone) return F.list.early ? box("search", "Nothing found yet.", "Search on for the rest of the bucket.") : box("trash", "No deleted files.", "What is deleted here can be brought back for as long as its versions are kept.");
  if (F.list.early) return box("search", "Nothing found yet.", "Search on for the rest of the bucket.");
  if (F.find) return box("search", "No file is like that.", F.find.here ? "Try the whole bucket, or fewer filters." : "Try a shorter part of the name, or fewer filters.", btn("allfiles", "Clear filters"));
  if (F.from.length) return box("files", "There are no more files.", "This is the last page.");
  if (!F.writes) return box("files", "Nothing here yet.", "Files that are stored here appear in this list.");
  return box("upload", "Nothing here yet.", "Drop files or folders here, or choose them from your computer.", btn("upload", "Choose files", "main") + btn("upfolder", "Choose a folder"), "drops")
    + (ME.s3Port && ME.auth ? `<div class="fbhow"><p class="help">Or from a terminal, ${btn("s3use", "once the aws command knows this server", "link")}:</p>${copy(`aws s3 cp photo.jpg s3://${F.bucket}/${F.folder} --profile kalkidb`)}</div>` : "");
}
/** What can be done with all that is chosen. It takes the place of the path. */
function pickedBar() {
  if (!F.picked.size) return "";
  const files = listed().filter(f => F.picked.has(f.key)), bytes = files.reduce((s, f) => s + Number(f.size || 0), 0), dirs = F.picked.size - files.length, one = F.picked.size === 1;
  const b = (act, k, t, cls = "") => `<button type="button" class="small signed ${cls}" data-act="${act}" data-arg="" aria-label="${t}">${fsign(k)}<span>${t}</span></button>`, sum = [files.length && dirs ? `${many(dirs, "folder")}, ${many(files.length, "file")}` : "", bytes ? `${size(bytes)}${dirs ? " plus folder contents" : ""}` : ""].filter(Boolean).join(" · ");
  return `${signBtn("unpick", "cross", "Clear selection", "", "ghost")}<b role="status">${num(F.picked.size)} selected</b><span class="help">${sum}</span><div class="row">${F.gone ? F.writes ? b("undeletes", "restore", "Bring back") : "" : b("zipfiles", "download", "Download")}${F.writes && !F.gone ? (one ? b("renamepick", "rename", "Rename", "wider") : "") + b("movefiles", "move", "Move", "wider") + b("copyfiles", "duplicate", "Copy", "wider") + b("delfiles", "trash", "Delete", "danger") + signBtn("pickmenu", "dots", "More", "", "ghost narrow", 'aria-haspopup="menu"') : ""}</div>`;
}

// ---- drawing anew ----
/** Draws what is below the tabs. The search field stays as it is while someone types in it. */
function drawFolder() {
  if (!$("#fb")) return;
  const held = document.activeElement, tools = $("#fbtools"), key = held?.closest?.("[data-key]")?.dataset.key, typing = held?.name === "text" && tools.contains(held);
  if (typing) { const at = held.selectionStart, now = held.value; put("fbtools", fileTools()); const e = $("[name=text]", tools); e.value = now; if (e !== held) { e.focus({ preventScroll: true }); e.setSelectionRange(at, at) } } else put("fbtools", fileTools());
  put("fbpath", filePath()); put("fblist", fileList()); put("fbdrop", dropNote()); put("picked", pickedBar());
  $("#fb").removeAttribute("aria-busy");
  if (key && !document.activeElement?.closest("[data-key]")) rowOf(key)?.focus({ preventScroll: true });
  if (!side.hidden && side.key) markOpen(side.key);
  showPicked();
}
/** Gets the folder again and shows it. The rest of the page stays as it is, unless it is another bucket. */
async function newFolder() {
  if (where() !== "files" || D.shown !== "files" || D.fail || $("#fb")?.dataset.bucket !== F.bucket) return load(true, loadFiles);
  $("#fb").setAttribute("aria-busy", "true");
  try { await loadFolder() } catch { return load(true, loadFolder) }
  drawFolder();
}
const rowOf = key => $$("#fblist [data-key]").find(r => r.dataset.key === key);
/** Shows what is chosen, without drawing the list anew. */
function showPicked() {
  for (const r of $$("#fblist [data-key]")) { const on = F.picked.has(r.dataset.key); r.classList.toggle("picked", on); r.setAttribute("aria-selected", on); $("input[data-act=pickfile]", r).checked = on }
  const n = $$("#fblist [data-key]").length;
  for (const all of $$("[data-act=pickall]")) { all.checked = n > 0 && F.picked.size === n; all.indeterminate = F.picked.size > 0 && F.picked.size < n }
  $("#fb")?.classList.toggle("picking", F.picked.size > 0);
  put("picked", pickedBar());
}
/** Chooses one, or with `range` all between it and the one before. */
function pick(key, on, range) {
  const keys = $$("#fblist [data-key]").map(r => r.dataset.key), a = keys.indexOf(FB.from), b = keys.indexOf(key);
  for (const k of range && a >= 0 ? keys.slice(Math.min(a, b), Math.max(a, b) + 1) : [key]) if (on) F.picked.add(k); else F.picked.delete(k);
  FB.from = key;
  showPicked();
}

// ---- the address ----
// It names the bucket and the folder, #files/photos/2026/, so that both can be kept, sent to others and gone back to.
const placeUrl = (bucket, folder) => `#files/${[bucket, ...folder.split("/")].map(encodeURIComponent).join("/")}`;
/** Takes bucket and folder from the address, if it has them. */
function readPlace() {
  const [page, bucket, ...folder] = location.hash.slice(1).split("/");
  if (page !== "files" || !bucket) return false;
  let to; try { to = [bucket, folder.join("/")].map(decodeURIComponent) } catch { return false }
  if (to[1] && !to[1].endsWith("/")) to[1] += "/";
  if (to[0] === F.bucket && to[1] === F.folder && !finding()) return false;
  if (to[0] !== F.bucket) openBucket(to[0]);
  F.tab = "files"; openFolder(to[1]);
  return true;
}
/** Has the address say what is open. `step`: "Back" leads to where one was before. */
function notePlace(step) {
  const url = placeUrl(F.bucket, F.folder);
  if (F.bucket && location.hash.split("/")[0] === "#files" && location.hash !== url) history[step ? "pushState" : "replaceState"](null, "", url);
}
addEventListener("hashchange", e => {
  const was = $("#fb") && where() === "files", other = readPlace();
  if (!was) return; // app.js opens the page
  e.stopImmediatePropagation();
  if (other) { closeSide(); newFolder() }
});

// ---- menus ----
/** A menu at a button, or at the pointer. Each entry: [sign, words, action, argument, { danger, keys }], or null for a line between. */
function openMenu(all, at) {
  $("#fmenu")?.remove();
  const m = Object.assign(document.createElement("div"), { id: "fmenu", popover: "auto" }), from = document.activeElement;
  m.setAttribute("role", "menu");
  m.innerHTML = all.map(e => e ? `<button type="button" role="menuitem" tabindex="-1" class="${e[4]?.danger ? "danger" : ""}" data-act="${e[2]}" data-arg="${esc(e[3] ?? "")}">${fsign(e[0])}<span>${e[1]}</span>${e[4]?.keys ? `<kbd>${e[4].keys}</kbd>` : ""}</button>` : '<div role="separator"></div>').join("");
  document.body.append(m); m.showPopover();
  const r = at.getBoundingClientRect?.(), w = m.offsetWidth, h = m.offsetHeight, x = r ? r.right - w : at.x, y = r ? r.bottom + 4 : at.y;
  m.style.left = Math.max(8, Math.min(x < 8 && r ? r.left : x, innerWidth - w - 8)) + "px";
  m.style.top = Math.max(8, y + h > innerHeight - 8 ? (r ? r.top - h - 4 : y - h) : y) + "px";
  const items = $$("button", m);
  items[0]?.focus();
  m.addEventListener("keydown", e => { const i = items.indexOf(document.activeElement), to = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: items.length - 1 }[e.key]; if (to !== undefined) { e.preventDefault(); items.at(to % items.length).focus() } if (e.key === "Tab") m.hidePopover(); e.stopPropagation() });
  m.addEventListener("click", () => { if (from?.isConnected) from.focus({ preventScroll: true }); m.hidePopover() }, true);
  m.addEventListener("toggle", e => { if (e.newState === "closed") { if (m.contains(document.activeElement) && from?.isConnected) from.focus({ preventScroll: true }); m.remove() } });
}
function entryMenu(key, at) {
  if (F.gone) return openMenu([["eye", "See versions", "gonefile", key], ...F.writes ? [["restore", "Bring back", "undelete", key]] : []], at);
  const many = F.picked.size > 1 && F.picked.has(key), f = fileOf(key), dir = key.endsWith("/") && !f;
  if (many) return openMenu([["download", "Download as zip", "zipfiles"], ...F.writes ? [["move", "Move", "movefiles"], ["duplicate", "Copy", "copyfiles"], null, ["trash", `Delete ${num(F.picked.size)} entries`, "delfiles", "", { danger: true }]] : []], at);
  const uri = ["link", "Copy S3 address", "copy", `s3://${F.bucket}/${key}`];
  openMenu(dir ? [["files", "Open", "folder", key, { keys: "Enter" }], ["download", "Download as zip", "zipfolder", key], null, uri, ...F.writes ? [null, ["rename", "Rename", "renameone", key, { keys: "F2" }], ["move", "Move", "movefolder", key], ["duplicate", "Copy", "copyfolder", key], null, ["trash", "Delete", "delfolder", key, { danger: true }]] : []]
    : [["eye", "Preview", "bigfile", key, { keys: "Space" }], ["details", "Details", "file", key, { keys: "Enter" }], ["download", "Download", "getfile", key], null, ...ME.s3Port ? [["out", "Share with a link", "filelink", key]] : [], uri, ...F.writes ? [null, ["rename", "Rename", "renameone", key, { keys: "F2" }], ["move", "Move", "movefile", key], ["duplicate", "Copy", "copyfile", key], ["text", "Change details", "editkey", key], null, ["trash", "Delete", "delfile", key, { danger: true, keys: "Del" }]] : []], at);
}
document.addEventListener("contextmenu", e => { const r = e.target.closest("#fblist [data-key]"); if (r && !(e.shiftKey && e.button === 2)) { e.preventDefault(); r.focus({ preventScroll: true }); entryMenu(r.dataset.key, e.button === 2 ? { x: e.clientX, y: e.clientY } : $("[data-act=filemenu]", r) || r) } });

// ---- the pointer and the keys ----
// These come before what app.js does with a click or a key, and keep it from that.
/** Makes this entry the one that the key Tab leads to. */
function goTo(row) { FB.at = row.dataset.key; $$("#fblist [data-key][tabindex='0']").forEach(r => r.tabIndex = -1); row.tabIndex = 0 }
const stopHere = e => { e.preventDefault(); e.stopImmediatePropagation() };
document.addEventListener("click", e => {
  for (const d of $$("details.chip[open]")) if (!d.contains(e.target)) d.open = false;
  const row = e.target.closest?.("#fblist [data-key]"), a = e.target.closest?.("#fb a[href^='#files/']");
  if (a) { if (e.ctrlKey || e.metaKey || e.shiftKey) return void e.stopImmediatePropagation(); e.preventDefault() } // the browser opens it in a new tab
  if (!row) return;
  goTo(row);
  const key = row.dataset.key;
  if (e.target.matches("[data-act=pickfile]")) { e.stopImmediatePropagation(); return pick(key, e.target.checked, e.shiftKey) }
  if (e.target.closest(".hit")) return e.stopImmediatePropagation(); // (its box gets a click of its own)
  if (!e.target.closest("button") && (e.ctrlKey || e.metaKey || e.shiftKey)) { stopHere(e); getSelection()?.removeAllRanges(); pick(key, e.shiftKey || !F.picked.has(key), e.shiftKey) }
}, true);
document.addEventListener("dblclick", e => { const r = e.target.closest?.("#fblist [data-act=file]"); if (r && !e.target.closest("button,input")) act("bigfile", r.dataset.key, r) });
document.addEventListener("keydown", e => {
  if (!$("#fb") || dlg.open || $("#fmenu") || e.altKey) return;
  const typing = e.target.matches("input:not([type=checkbox],[type=radio]),textarea,select"), ctrl = e.ctrlKey || e.metaKey, row = e.target.closest("#fblist [data-key]"), own = row === e.target, key = row?.dataset.key;
  if (e.key === "Escape") { const d = $("details.chip[open]"); if (d) { stopHere(e); d.open = false; $("summary", d).focus() } else if (typing && e.target.name === "text" && e.target.value) { stopHere(e); e.target.value = ""; act("allfiles") } else if (side.hidden && F.picked.size) { F.picked.clear(); showPicked() } return }
  if (typing) return;
  if (e.key === "/" && !ctrl && $("#fb [name=text]")) { stopHere(e); return $("#fb [name=text]").select() }
  if (ctrl && e.key.toLowerCase() === "a" && !side.contains(e.target)) { stopHere(e); $$("#fblist [data-key]").forEach(r => F.picked.add(r.dataset.key)); return showPicked() }
  if (ctrl || side.contains(e.target)) return;
  const rows = $$("#fblist [data-key]");
  if (["ArrowDown", "ArrowUp", "ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key) && (own || !row && e.target === document.body) && rows.length) {
    const tiles = row?.classList.contains("ftile"), i = rows.indexOf(row);
    if (!tiles && /Left|Right/.test(e.key)) return;
    // (among tiles, up and down lead to the nearest one in the row above or below)
    const next = s => { if (!tiles) return rows[i + s]; const a = row.getBoundingClientRect(), all = rows.map(r => [r, r.getBoundingClientRect()]).filter(([, b]) => s > 0 ? b.top > a.bottom - 4 : b.bottom < a.top + 4), y = s > 0 ? Math.min(...all.map(x => x[1].top)) : Math.max(...all.map(x => x[1].top)); return all.filter(x => Math.abs(x[1].top - y) < 4).sort((p, q) => Math.abs(p[1].left - a.left) - Math.abs(q[1].left - a.left))[0]?.[0] };
    const to = i < 0 ? rows[0] : { ArrowDown: () => next(1), ArrowUp: () => next(-1), ArrowRight: () => rows[i + 1], ArrowLeft: () => rows[i - 1], Home: () => rows[0], End: () => rows.at(-1) }[e.key]();
    stopHere(e);
    if (!to) return;
    goTo(to); to.focus({ preventScroll: true }); to.scrollIntoView({ block: "nearest" });
    if (e.shiftKey) { if (FB.from === null) FB.from = key; pick(to.dataset.key, true, true) }
    else if (!side.hidden && side.key && to.dataset.act === "file") { clearTimeout(FB.typing); FB.typing = setTimeout(() => { if (document.activeElement === to) act("file", to.dataset.key, to) }, 150) }
    return;
  }
  if (!own) { if (e.key === "Delete" && F.picked.size && F.writes && !F.gone) { stopHere(e); act("delfiles") } return }
  if (e.key === " " && row.dataset.act === "file") { stopHere(e); return void act("bigfile", key, row) }
  if (e.key === "Enter" && row.classList.contains("ftile")) { stopHere(e); return row.click() }
  if (e.key === "F2" && F.writes && !F.gone) { stopHere(e); return void act("renameone", key) }
  if (e.key.toLowerCase() === "x") { stopHere(e); return pick(key, !F.picked.has(key), false) }
  if (e.key === "Delete" && F.writes && !F.gone) { stopHere(e); if (F.picked.size) act("delfiles"); else act(fileOf(key) ? "delfile" : "delfolder", key) }
}, true);
// the search follows what is typed, and the kind is taken at once
document.addEventListener("input", e => {
  const form = e.target.closest?.(".fbfind");
  if (!form || e.target.name !== "text") return;
  clearTimeout(FB.typing);
  FB.typing = setTimeout(() => { if (form.isConnected) form.requestSubmit() }, 300);
});
document.addEventListener("change", e => { const form = e.target.closest?.(".fbfind"); if (form && e.target.name === "kind") form.requestSubmit() });

// ---- dragging files onto a folder ----
let dragged = null;
const dropPlace = e => { const p = dragged && e.target.closest?.("[data-drop]"); return p && !dragged.includes(p.dataset.drop) && p.dataset.drop !== listBase() ? p : null };
document.addEventListener("dragstart", e => {
  const r = e.target.closest?.("#fblist [data-key]");
  if (!r) return;
  dragged = F.picked.has(r.dataset.key) ? [...F.picked] : [r.dataset.key];
  e.dataTransfer.effectAllowed = "move"; e.dataTransfer.setData("application/x-kalkidb-files", "");
  const note = Object.assign(document.createElement("div"), { id: "dragnote", textContent: dragged.length === 1 ? plain(fileName(dragged[0])) : `${num(dragged.length)} entries` });
  document.body.append(note); e.dataTransfer.setDragImage(note, -12, -8); setTimeout(() => note.remove());
});
document.addEventListener("dragover", e => { const p = dropPlace(e); $$(".dropping").forEach(x => x !== p && x.classList.remove("dropping")); if (p) { e.preventDefault(); p.classList.add("dropping") } });
document.addEventListener("dragend", () => { dragged = null; $$(".dropping").forEach(x => x.classList.remove("dropping")) });
document.addEventListener("drop", e => {
  const p = dropPlace(e);
  if (!p) return;
  e.preventDefault();
  const to = p.dataset.drop, all = dragged, dirs = new Set(F.list.folders), keys = all.filter(k => !dirs.has(k)), folders = all.filter(k => dirs.has(k)), base = listBase(), bucket = F.bucket;
  dragged = null;
  ask(`Move ${all.length === 1 ? esc(plain(fileName(all[0]))) : `${num(all.length)} entries`}?`, `<p>${all.length === 1 ? "It goes" : "They go"} to <b>${esc(plain(`${bucket}/${to}`))}</b>. Files that are there already stay. Links to the old ${all.length === 1 ? "name" : "names"} end, and programs have to ask for the new ${all.length === 1 ? "one" : "ones"}.</p>`, "Move", () => {
    closeSide(); carry(bucket, bucket, [{ keys, base, to }, ...folders.map(prefix => ({ prefix, base, to }))], true, false).catch(e => say(e.message));
  });
});

const BROWSE_ACTS = {
  bucket: a => { openBucket(a); newFolder() },
  folder: a => { closeSide(); openFolder(a); notePlace(true); return newFolder() },
  scope: here => { F.find = { ...F.find, here }; F.from = []; F.picked.clear(); return newFolder() },
  deep: () => { const on = !F.deep; F.deep = on; F.from = []; F.list = null; F.picked.clear(); return newFolder() },
  notext: () => { const form = $(".fbfind"); form.elements.text.value = ""; form.elements.text.focus(); form.requestSubmit() },
  toolmenu: (_, b) => openMenu([["refresh", "Refresh", "refiles"], ...F.gone || F.find ? [] : [["list", F.deep ? "Show folders" : "Include subfolders", "deep"]], ...F.keeps || F.gone ? [["trash", F.gone ? "Back to the files" : "Deleted files", "goners"]] : []], b),
  pickmenu: (_, b) => openMenu([...F.picked.size === 1 ? [["rename", "Rename", "renamepick"]] : [], ["move", "Move", "movefiles"], ["duplicate", "Copy", "copyfiles"]], b),
  renamepick: () => askRename([...F.picked][0]), renameone: key => askRename(key),
  allfiles: () => { clearTimeout(FB.typing); const e = $("#fb [name=text]"); if (e) e.value = ""; openFolder(F.folder); return newFolder() },
  refiles: () => newFolder(),
  filepage: a => { if (+a < 0) F.from.pop(); else if (F.list?.next) F.from.push(F.list.next); else return; F.picked.clear(); F.list = { ...F.list, next: null }; return newFolder().then(() => $("#fb")?.scrollIntoView({ block: "nearest" })) }, // a second click before the answer does nothing
  // small names and large sizes and new files first, and the other way round with a second click
  sortfiles: by => { F.down = F.sort === by ? !F.down : by !== "name"; F.sort = by; F.from = []; F.picked.clear(); return newFolder() },
  fview: a => { FB.view = a; try { if (a === "list") localStorage.removeItem("files-view"); else localStorage.setItem("files-view", a) } catch { } drawFolder(); $(`[data-act=fview][data-arg=${a}]`)?.focus() },
  pickall: (_, box) => { $$("#fblist [data-key]").forEach(r => box.checked ? F.picked.add(r.dataset.key) : F.picked.delete(r.dataset.key)); showPicked() },
  unpick: () => { F.picked.clear(); showPicked() },
  quick: (a, b) => { const form = b.closest("form"); for (const [k, v] of Object.entries(JSON.parse(a))) form.elements[k].value = v; form.requestSubmit() },
  filemenu: (key, b) => entryMenu(key, b),
  upmenu: (_, b) => openMenu([["file", "Upload files", "upload"], ["files", "Upload a folder", "upfolder"], ...ME.s3Port && ME.auth ? [null, ["link", "Link for uploading", "uplink"]] : []], b),
  pathmenu: (_, b) => { const parts = F.folder.split("/").slice(0, -1); openMenu(parts.slice(0, -2).map((p, i) => ["files", esc(plain(p) || "/"), "folder", parts.slice(0, i + 1).map(p => p + "/").join("")]), b) },
  newfolder: () => ask("New folder", `<label>Name<input name="folder" autocomplete="off" spellcheck="false" required></label><p class="help">In ${esc(plain(`${F.bucket}/${F.folder}`))}. A slash makes one folder in another.</p>`, "Create folder", async f => {
    const name = f.get("folder").trim().replace(/^\/+|\/+$/g, "");
    if (!name) throw Error("Give the folder a name.");
    const bucket = F.bucket, key = `${F.folder}${name}/`;
    // (an empty file with the folder's name holds its place, as S3's own console does it. One that is there already is left alone)
    if (!(await askFiles("there", { bucket, keys: [key] })).keys.length) {
      const r = await fetch(fileUrl(key, "&type=application/x-directory"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "" });
      if (!r.ok) throw Error(await r.text());
    }
    openFolder(key); notePlace(true); await newFolder();
  }),
};
const BROWSE_FORMS = {
  filefind: async f => {
    const w = Object.fromEntries(["text", "kind", "least", "most", "since", "until", "here"].map(k => [k, (f.get(k) || "").trim()]));
    for (const k of ["least", "most"]) if (w[k] && !/^\d{1,9}([.,]\d{1,6})?$/.test(w[k])) throw Error("A size is a number of megabytes, such as 2.5.");
    clearTimeout(FB.typing);
    const find = Object.entries(w).some(([k, v]) => v && k !== "here") ? w : null;
    if (JSON.stringify(find) === JSON.stringify(F.find) && !F.from.length) return;
    Object.assign(F, { find, from: [] }); F.picked.clear();
    await newFolder();
  },
};

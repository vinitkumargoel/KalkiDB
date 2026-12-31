"use strict";
// The page "Buckets": the list of all buckets, how a new one is made, and the head above the tabs of one bucket. Its tab "Settings" is in
// bucket.js, "Monitoring" in storage.js. Loaded after pages.js. Names of styles that only these pages have begin with "bk-", see buckets.css.

Object.assign(SIGNS, {
  lock: '<rect x="4.5" y="10.5" width="15" height="10" rx="2"/><path d="M8 10.5V7a4 4 0 0 1 8 0v3.5"/>',
  globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c2.6 2.6 3.8 5.6 3.8 9s-1.2 6.4-3.8 9c-2.6-2.6-3.8-5.6-3.8-9S9.4 5.6 12 3z"/>',
  history: '<path d="M3.5 12a8.5 8.5 0 1 0 2.6-6.100L3.5 8.5"/><path d="M3.5 3.500v5h5M12 7.500V12l3 2"/>',
  bin: '<path d="M4 7h16M9.5 7V4.500h5V7M6 7l1 12.500a1.5 1.5 0 0 0 1.5 1.500h7a1.5 1.5 0 0 0 1.5-1.500L18 7M10 11v6M14 11v6"/>',
  gauge: '<path d="M4.5 18.500a9 9 0 1 1 15 0"/><path d="M12 13.500l4-4.5"/>',
  bell: '<path d="M6 9.500a6 6 0 0 1 12 0c0 5.5 2 7 2 7H4s2-1.5 2-7M10 20a2.2 2.2 0 0 0 4 0"/>',
  tag: '<path d="M3.5 4.500v7l9 9 8-8-9-9h-7a1 1 0 0 0-1 1z"/><path d="M8 8v.01"/>',
  dots: '<path d="M5 12h.01M12 12h.01M19 12h.01"/>', updown: '<path d="M8 9.500L12 5.500l4 4M8 14.500l4 4 4-4"/>', copy: '<rect x="8.5" y="8.5" width="12" height="12" rx="2"/><path d="M15.5 8.500V5.500a2 2 0 0 0-2-2h-8a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h3"/>',
  gear: '<path d="M4 7.500h9M17 7.500h3M4 16.500h3M11 16.500h9"/><circle cx="15" cy="7.5" r="2"/><circle cx="9" cy="16.5" r="2"/>', web: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9h18M6.5 6.500h.01M9.5 6.500h.01"/>', up: '<path d="M12 19V5M6.5 10.500L12 5l5.5 5.5"/>', down: '<path d="M12 5v14M6.5 13.500L12 19l5.5-5.5"/>',
});

/** What the list shows: buckets with `q` in their names, of the kind `see`, in the order `sort`. */
const B = { q: "", see: "all", sort: "name", down: false };

// ---- pieces ----
const bkBadge = (kind, icon, text, title = "") => `<span class="bk-badge ${kind}"${title ? ` title="${esc(title)}"` : ""}>${sign(icon)}${text}</span>`;
/** Whether anyone may read the bucket, from what filesStatus says of it. */
const bkAccess = s => !s ? "" : s.public === "all" ? bkBadge("open", "globe", "Public") : s.public ? bkBadge("open", "globe", "Partly public", "Anyone may read some of the files, or see their names") : bkBadge("", "lock", "Private");
/** A switch that does something at once, or asks first: it stands where it is until the page is drawn anew. */
const bkSwitch = (act, arg, on, name) => `<button type="button" role="switch" class="bk-switch" aria-checked="${!!on}" aria-label="${esc(name)}" data-act="${act}" data-arg="${esc(arg)}"></button>`;
const bkMenu = (what, arg, name) => `<button type="button" class="only bk-more" data-act="bkmenu" data-arg="${esc(`${what}:${arg}`)}" aria-haspopup="menu" aria-label="${esc(name)}">${sign("dots")}</button>`;
const bkItem = (icon, act, text, arg = "", cls = "") => `<button type="button" role="menuitem" class="${cls}" data-act="${act}" data-arg="${esc(arg)}">${icon ? sign(icon) : ""}<span class="cut">${text}</span></button>`;
/** What opens a row, for the keyboard and for screen readers: the click goes on to the row, which is what the mouse may use as a whole. */
const bkOpener = text => `<button type="button" class="link bk-opener"><b>${text}</b></button>`;
/** What keeps a bucket from being deleted, in words. */
const bkHolds = s => [Number(s?.files) && many(s.files, "file"), Number(s?.oldFiles) && many(s.oldFiles, "older version")].filter(Boolean).join(" and ");
/** Everything that takes room in a bucket: files, older versions, and what has come of uploads. */
const bkRoom = s => storeSum(s || {}, "bytes", "oldBytes", "partBytes");
const bkUrl = name => `${s3Url()}/${name}`;
const bkCopy = (text, what) => `<span class="bk-copy"><code title="${esc(text)}">${esc(text)}</code><button type="button" class="only" data-act="copy" data-arg="${esc(text)}" aria-label="Copy ${what}">${sign("copy")}</button></span>`;
const bkStat = (name, value, help = "") => `<div><dt>${name}</dt><dd><b>${value}</b>${help ? `<span class="help">${help}</span>` : ""}</dd></div>`;

// ---- a menu that opens at a button ----
const bkPop = document.body.appendChild(Object.assign(document.createElement("div"), { id: "bkpop", popover: "auto" }));
let bkFrom = null, bkShut = 0;
bkPop.addEventListener("toggle", e => { if (e.newState === "closed") { bkShut = Date.now(); bkFrom?.setAttribute("aria-expanded", "false"); if (bkPop.contains(document.activeElement) || document.activeElement === document.body) bkFrom?.focus({ preventScroll: true }); bkPop.innerHTML = "" } });
bkPop.addEventListener("click", e => { if (e.target.closest("[data-act]")) bkPop.hidePopover() });
bkPop.addEventListener("keydown", e => {
  const all = $$("button", bkPop).filter(b => !b.hidden), i = all.indexOf(document.activeElement), to = { ArrowDown: all[(i + 1) % all.length], ArrowUp: all.at(i < 1 ? -1 : i - 1), Home: all[0], End: all.at(-1) }[e.key];
  if (to && !(e.target.matches("input") && /Home|End/.test(e.key))) { e.preventDefault(); to.focus() }
});
bkPop.addEventListener("input", e => { for (const b of $$(".bk-to", bkPop)) b.hidden = !b.textContent.toLowerCase().includes(e.target.value.trim().toLowerCase()) });
addEventListener("scroll", () => { if (!bkPop.matches(":popover-open")) return; const at = bkFrom.getBoundingClientRect(); if (at.bottom < 56 || at.top > innerHeight) bkPop.hidePopover(); else bkPlace() }, { passive: true });
function bkOpen(from, html) {
  if (bkFrom === from && Date.now() - bkShut < 200) return; // the click that closed it was on the same button
  bkFrom = from; bkPop.innerHTML = html; bkPop.showPopover(); from.setAttribute("aria-expanded", "true");
  bkPlace(); $("input,button", bkPop)?.focus({ preventScroll: true });
}
function bkPlace() {
  const from = bkFrom, at = from.getBoundingClientRect(), { offsetWidth: w, offsetHeight: h } = bkPop, below = at.bottom + 6 + h < innerHeight;
  bkPop.style.left = `${Math.max(8, Math.min(innerWidth - w - 8, from.matches(".bk-more") ? at.right - w : at.left))}px`;
  bkPop.style.top = `${below ? at.bottom + 6 : Math.max(8, at.top - 6 - h)}px`;
}

// ---- all buckets ----
const BUCKETS_PAGE = {
  load: async () => { await Promise.all([loadBuckets(), F.all === "keys" ? loadS3Keys() : F.all === "use" ? null : loadStorage()]) },
  html: () => head("Buckets", "Object storage beside your database, for any program that speaks S3.", F.all === "keys" ? ME.auth && F.keys?.length ? btn("news3key", "Create key", "main") : "" : F.writes && F.buckets?.length && F.all !== "use" ? btn("newbucket", "Create bucket", "main") : "")
    + tabsOf(BUCKETS_TABS, F.all) + { buckets: bucketList, overview: storagePage, keys: s3KeysPage, use: usePage }[F.all](),
  get tick() { return F.all === "overview" ? storageTick : undefined },
  show: storageShow,
};
const noBuckets = () => `<div class="empty bk-empty"><span class="bk-tile">${sign("buckets")}</span><h2>There are no buckets yet</h2><p class="help">A bucket holds files such as images, backups and exports. ${F.writes ? "Create one here, or let a program do it over S3." : "Your user may not make one."}</p>${F.writes ? btn("newbucket", "Create bucket", "main") : ""}</div>`;

/** Numbers of all buckets, and which of them take the most room. */
function bkSummary() {
  const all = F.buckets.map(b => F.stats.get(b.name)).filter(Boolean), counts = all.length && all.every(s => s.files != null), sum = f => all.reduce((n, s) => n + f(s), 0), left = storeLeft(), total = sum(bkRoom), old = sum(s => storeSum(s, "oldBytes"));
  if (!all.length) return "";
  return `<section class="bk-sum"><dl class="bk-stats">${bkStat("Storage used", counts ? size(total) : "Counting", counts && old ? `${size(old)} in older versions` : "")}${bkStat("Files", counts ? num(sum(s => Number(s.files))) : "Counting")}${bkStat("Buckets", num(F.buckets.length), (n => n ? `${num(n)} public` : "All private")(all.filter(s => s.public).length))}${left == null ? "" : bkStat("Free space", size(left), storeTight() ? state("warn", "Running low") : "")}</dl>${counts ? bkSplit(all, total) : ""}</section>`;
}
function bkSplit(all, total) {
  const big = all.filter(bkRoom).sort((a, b) => bkRoom(b) - bkRoom(a)), top = big.slice(0, big.length > 5 ? 4 : 5), rest = big.slice(top.length), parts = [...top.map((s, i) => [esc(s.name), bkRoom(s), `c${i}`]), ...rest.length ? [[many(rest.length, "other bucket"), rest.reduce((n, s) => n + bkRoom(s), 0), "bk-rest"]] : []];
  if (parts.length < 2) return "";
  return `<div class="bk-split" aria-hidden="true">${parts.map(([, n, c]) => `<span class="${c}" data-width="${100 * n / total}"></span>`).join("")}</div><ul class="bk-key">${parts.map(([name, n, c]) => `<li><i class="${c}"></i><span class="cut" title="${name}">${name}</span><b>${size(n)}</b><span class="help">${bkShare(100 * n / total)}</span></li>`).join("")}</ul>`;
}
const bkShare = p => p > 0 && p < 1 ? "<1%" : `${num(p)}%`;

const BK_ORDER = { name: b => b.name, at: b => +(b.at || 0), files: (b, s) => Number(s?.files || 0), size: (b, s) => bkRoom(s) };
function bkShown() {
  const of = b => F.stats.get(b.name), by = BK_ORDER[B.sort], q = B.q.trim().toLowerCase();
  const all = F.buckets.filter(b => b.name.includes(q) && (B.see === "all" || (B.see === "public") === !!of(b)?.public)).sort((a, b) => { const x = by(a, of(a)), y = by(b, of(b)); return x < y ? -1 : x > y ? 1 : 0 });
  return B.down ? all.reverse() : all;
}
const bkHead = (k, text) => `<button type="button" class="link bk-sort" data-act="bksort" data-arg="${k}">${B.sort === k ? `<b>${text}</b>${sign(B.down ? "down" : "up")}` : text}</button>`;
function bkLimit(s) {
  const of = s && storeLimit(s), m = s?.most || {};
  return of == null ? '<span class="help">No limit</span>' : `<div class="bk-limit"><span>${bkShare(of)} of ${m.bytes && 100 * bkRoom(s) / Number(m.bytes) >= of - 1e-9 ? size(m.bytes) : many(m.files, "file")}</span>${meter(of)}</div>`;
}
function bkRows() {
  const has = s => [s?.versions === "on" && bkBadge("", "history", "Versioning"), s?.rules && bkBadge("", "bin", many(s.rules, "lifecycle rule"))].filter(Boolean).join("");
  const rows = bkShown().map(b => { const s = F.stats.get(b.name), n = esc(b.name); return `<tr data-act="storebucket" data-arg="${n}"><td class="bk-name" title="${n}"><span class="named"><span class="bk-tile">${sign("buckets")}</span>${bkOpener(n)}</span></td><td>${bkAccess(s)}</td><td class="n">${!s ? "" : s.files == null ? '<span class="help">Counting</span>' : `${num(s.files)}<span class="bk-unit"> ${Number(s.files) === 1 ? "file" : "files"}</span>`}</td><td class="n">${s?.bytes == null ? "" : size(bkRoom(s))}</td><td class="wide ${s && storeLimit(s) == null ? "bk-less" : ""}">${bkLimit(s)}</td><td class="bk-has">${has(s)}</td><td class="nowrap bk-less">${b.at ? day(b.at) : ""}</td><td class="n">${bkMenu("bucket", b.name, `More for ${b.name}`)}</td></tr>` });
  const all = table([bkHead("name", "Name"), "Access", ">" + bkHead("files", "Files"), ">" + bkHead("size", "Size"), "Limit", "Features", bkHead("at", "Created"), ""], rows, B.q || B.see !== "all" ? "No bucket matches." : "", "bk-list");
  return all.replace(/<th( class="n")?>(?=<button[^>]*><b>)/, `<th$1 aria-sort="${B.down ? "descending" : "ascending"}">`);
}
function bucketList() {
  if (!F.buckets.length) return noBuckets();
  const see = (k, t) => `<button type="button" data-act="bksee" data-arg="${k}" aria-pressed="${B.see === k}">${t}</button>`;
  return `${bkSummary()}<div class="bk-bar"><label class="with">${sign("search")}<input id="bkq" value="${esc(B.q)}" placeholder="Find a bucket" aria-label="Part of a bucket's name" autocomplete="off" spellcheck="false"></label><div class="seg" role="group" aria-label="Access">${see("all", "All")}${see("private", "Private")}${see("public", "Public")}</div></div><div id="bklist">${bkRows()}</div>`;
}
document.addEventListener("input", e => { if (e.target.id === "bkq") { B.q = e.target.value; put("bklist", bkRows()) } });

// ---- the page of one bucket ----
function filesPage() {
  if (!F.bucket) return head("Buckets", "Object storage beside your database, for any program that speaks S3.") + noBuckets();
  return bucketHead(F.tab === "files" && typeof filesRight === "function" ? filesRight() : F.tab === "files" && F.writes ? btn("upload", "Upload files", "main") : "") + tabsOf(FILE_TABS, F.tab) + { files: bucketPage, settings: bucketTab }[F.tab]();
}
/** The same above both tabs. The name is a button that goes to another bucket. */
function bucketHead(right = "") {
  const s = F.stats.get(F.bucket), n = esc(F.bucket);
  return `<div class="head bk-head"><span class="bk-tile big">${sign("buckets")}</span><div><div class="row"><h1>${F.buckets.length > 1 ? `<button type="button" class="bk-pick" data-act="bkmenu" data-arg="pick:" aria-haspopup="listbox" aria-label="${n}, go to another bucket"><span class="cut">${n}</span>${sign("updown")}</button>` : `<span class="cut">${n}</span>`}</h1>${bkAccess(s)}${s?.versions === "on" ? bkBadge("", "history", "Versioning") : ""}</div><p id="bkline">${bucketLine()}</p></div><div class="row">${right}</div></div>`;
}
/** Its numbers in a line. */
function bucketLine() {
  const s = F.stats.get(F.bucket), b = F.buckets.find(b => b.name === F.bucket), old = Number(s?.oldFiles || 0);
  return [s?.files != null && many(s.files, "file"), s?.bytes != null && size(bkRoom(s)), old && many(old, "older version"), b?.at && `<span class="bk-made">Created ${day(b.at)}</span>`].filter(Boolean).join('<span class="bk-sep"> · </span>');
}
/** For when files were stored or deleted: asks for the numbers and puts them into the head, without drawing the page anew. */
async function bucketAgain() { await may(loadStats()); put("bkline", bucketLine()) }

// ---- a new bucket ----
/** What is wrong with a name, as the server would say it. Nothing, if it is right. */
function bkWrong(name) {
  if (F.buckets?.some(b => b.name === name)) return `There is a bucket ${name} already.`;
  if (!/^[a-z0-9.-]{3,63}$/.test(name)) return "A name has 3 to 63 lowercase letters, digits, dots and dashes.";
  if (!/^[a-z0-9].*[a-z0-9]$/.test(name)) return "A name begins and ends with a letter or a digit.";
  if (name.includes("..") || /^\d+(\.\d+){3}$/.test(name)) return "A name can't look like an IP address, or have two dots in a row.";
  return "";
}
const bkCard = (value, icon, title, help, on, off) => `<label class="bk-card"><input type="radio" name="access" value="${value}" ${on ? "checked" : ""} ${off ? "disabled" : ""}><i class="bk-dot"></i><span><b>${sign(icon)}${title}</b><span class="help">${help}</span></span></label>`;
const bkForm = () => `<p class="help bk-intro">You can change everything but the name later.</p>
<label class="bk-new">Name<input name="bucket" autocomplete="off" spellcheck="false" autocapitalize="none" maxlength="63" placeholder="product-photos" required aria-describedby="bkhint"><span class="help" id="bkhint">3 to 63 lowercase letters, digits, dots and dashes.</span></label>
<fieldset><legend>Access</legend><div class="bk-cards">${bkCard("private", "lock", "Private", "Only keys and signed links can read files.", true)}${bkCard("public", "globe", "Public", F.opens ? "Anyone with the address of a file can read it." : "Takes a user who also manages the database kalkidb_files.", false, !F.opens)}</div>
<div class="bk-sure" hidden>${alert(`<label class="check"><input type="checkbox" name="sure" value="1" aria-describedby="bksure"><span>I understand that anyone can read every file in this bucket, without a key or a sign-in.</span></label><p class="bk-err" id="bksure" role="alert" hidden>Confirm this, or choose Private.</p>`, "warn")}</div></fieldset>
<label class="bk-opt"><span><b>Versioning</b><span class="help">Files that are replaced or deleted can be brought back. Takes more space.</span></span><input type="checkbox" role="switch" class="bk-switch" name="versions" value="1"></label>
<div class="bk-opt"><span><b>Storage limit</b><span class="help">Uploads that would go over it are refused.</span></span><span class="bk-most"><input name="bytes" inputmode="decimal" placeholder="No limit" aria-label="At most" autocomplete="off"><select name="unit" aria-label="Unit">${BS_UNITS.map(([u]) => `<option ${u === "GB" ? "selected" : ""}>${u}</option>`).join("")}</select></span></div>`;
document.addEventListener("input", e => {
  const form = e.target.closest?.("dialog form");
  if (!form || !$(".bk-new", form)) return;
  if (e.target.name === "bucket") {
    const name = e.target.value.trim(), wrong = name && bkWrong(name), hint = $("#bkhint");
    hint.className = wrong && (name.length > 2 || /[^a-z0-9.-]/.test(name)) ? "bk-err" : "help";
    hint.innerHTML = !name || wrong && hint.className === "help" ? "3 to 63 lowercase letters, digits, dots and dashes." : wrong ? esc(wrong) : `Address: <code>${esc(bkUrl(name))}</code>`;
  }
  if (e.target.name === "sure") { $("#bksure").hidden = true; e.target.removeAttribute("aria-invalid"); $(".err", form).hidden = true }
  if (e.target.name === "access") $(".bk-sure", form).hidden = e.target.value !== "public";
});
async function bkMake(f) {
  const bucket = f.get("bucket").trim(), wrong = bkWrong(bucket), open = f.get("access") === "public", bytes = bsBytes(f);
  if (wrong) throw Error(wrong);
  if (open && !f.get("sure")) { const box = $("[name=sure]", dlg); $("#bksure").hidden = false; box.setAttribute("aria-invalid", "true"); box.focus(); throw Error("") }
  await askFiles("make", { bucket });
  // it is there from here on: if one of the rest fails, the page of the bucket is where to go on
  const set = (setting, to, more = {}) => askBucket("set", { bucket, setting, to, stamp: 0, ...more }); // (a new bucket has no settings, and 0 is the stamp of none)
  let failed = "";
  try {
    if (f.get("versions")) await set("versions", "on");
    if (bytes) await set("most", { bytes });
    if (open) await set("public", { read: [""], list: false }, { sure: bucket });
  } catch (e) { failed = e.message }
  openBucket(bucket);
  await toBucket(failed ? "settings" : "files");
  say(failed ? `Bucket created, but not all of its settings were saved. ${failed}` : "Bucket created.");
}

// ---- what buttons do ----
const BUCKETS_ACTS = {
  newbucket: () => ask("Create a bucket", bkForm(), "Create bucket", bkMake),
  dropbucket: async name => {
    const bucket = name || F.bucket;
    await may(loadStats());
    const holds = bkHolds(F.stats.get(bucket));
    if (holds) return ask(`${esc(bucket)} isn't empty`, `<p>It still holds ${holds}. Only an empty bucket can be deleted, so delete them first.</p>`, "Go to files", async () => { openBucket(bucket); await toBucket() });
    sure(`Delete bucket ${esc(bucket)}?`, "This can't be undone. Keys that name the bucket stay as they are.", bucket, "Delete bucket", async () => { await askFiles("drop", { bucket }); await toBuckets("buckets"); say("Bucket deleted.") });
  },
  bksort: by => { B.down = B.sort === by ? !B.down : by !== "name"; B.sort = by; put("bklist", bkRows()); $(`#bklist [data-act=bksort][data-arg=${by}]`)?.focus({ preventScroll: true }) },
  bksee: k => { B.see = k; $$("[data-act=bksee]").forEach(b => b.setAttribute("aria-pressed", b.dataset.arg === k)); put("bklist", bkRows()) },
  bkgo: name => { openBucket(name); return toBucket(F.tab) },
  bksettings: name => { openBucket(name); return toBucket("settings") },
  bkmenu: (a, b) => {
    const i = a.indexOf(":"), what = a.slice(0, i), name = a.slice(i + 1);
    if (what === "pick") return bkOpen(b, `${F.buckets.length > 8 ? '<input placeholder="Find a bucket" aria-label="Part of a bucket\'s name" autocomplete="off" spellcheck="false">' : ""}<div class="bk-all" role="listbox" aria-label="Buckets">${F.buckets.map(x => `<button type="button" role="option" class="bk-to" aria-selected="${x.name === F.bucket}" data-act="bkgo" data-arg="${esc(x.name)}">${x.name === F.bucket ? sign("check") : ""}<span class="cut">${esc(x.name)}</span></button>`).join("")}</div><hr><button type="button" data-act="storageall">${sign("buckets")}<span>All buckets</span></button>`);
    bkOpen(b, `<div role="menu" aria-label="${esc(name)}">${bkItem("files", "storebucket", "Open files", name) + bkItem("gear", "bksettings", "Settings", name) + bkItem("copy", "copy", "Copy S3 address", bkUrl(name)) + (F.writes ? "<hr>" + bkItem("bin", "dropbucket", "Delete", name, "danger") : "")}</div>`);
  },
  bklimit: name => { openBucket(name); BS.to = "Storage limit"; return toBucket("settings") },
  storageall: () => toBuckets("buckets"),
};
SIGNS.check = '<path d="M4.5 12.500l5 5 10-11"/>';

"use strict";
// One file on the page "Files", or some that were selected: looking at them, changing, moving, copying and deleting them, fetching them
// as a zip, and links. src/doors/dashboard/stored answers.

// ---- looking at one ----
const VIEWS = {
  image: (f, url, name) => Number(f.size) <= 50e6 ? `<img class="preview" src="${url}" alt="Preview of ${name}">` : "",
  film: (f, url, name) => `<video class="preview" src="${url}" controls preload="metadata" aria-label="${name}"></video>`,
  sound: (f, url, name) => `<audio class="preview" src="${url}" controls preload="metadata" aria-label="${name}"></audio>`,
};
const pairList = all => all.map(([k, v]) => `${esc(plain(k))}: ${esc(plain(v))}`).join("<br>");
const viewUrl = (key, version, how) => fileUrl(key, (version ? `&version=${encodeURIComponent(version)}` : "") + (how ? `&view=${how}` : ""));
/** What can be seen of a file here. Texts are asked for apart, and put in as text and nothing else. */
const preview = (f, version = "") => `<div id="look">${f.view === "text" ? '<p class="help">Loading.</p>' : VIEWS[f.view]?.(f, esc(viewUrl(f.key, version, 1)), esc(plain(fileName(f.key)))) || (f.view !== "pdf" && Number(f.size) ? btn("astext", "Show as text", "", JSON.stringify([f.key, version, Number(f.size)])) : "")}</div>`;
async function loadText(key, version, bytes) {
  const mine = $("#look");
  let html;
  try {
    const r = await fetch(viewUrl(key, version, "text")), text = await r.text();
    html = r.ok ? `<pre class="text" tabindex="0">${esc(plain(text))}</pre>${bytes > 262144 ? `<p class="help">The first 256 KB of ${size(bytes)}.</p>` : ""}` : `<p class="help">${esc(text)}</p>`;
  } catch { html = `<p class="help">Can't reach the server.</p>` }
  if (mine?.isConnected) mine.innerHTML = html;
}
const publicUrl = key => `${s3Url()}/${F.bucket}/${key.split("/").map(encodeURIComponent).join("/")}`;
/** Opens the panel of a file, or of an older version of it. */
async function openFile(key, tr, version = "") {
  const { file: f, public: open, versions } = await askFiles("card", { bucket: F.bucket, key, ...version && { version } }), name = esc(plain(fileName(key)));
  F.file = f;
  const change = !F.writes ? "" : version ? btn("bringback", "Bring back", "", JSON.stringify([key, version])) + btn("endversion", "Delete this version", "danger", JSON.stringify([key, version])) : `</div><div class="row lesser">${btn("movefile", "Move or rename", "small", key)}${btn("copyfile", "Copy", "small", key)}${btn("editfile", "Change details", "small")}${btn("delfile", "Delete", "small danger", key)}`;
  openSide(name, `${version ? `<p class="help">An older version, stored ${f.at.toLocaleString("en-GB")}.</p>` : ""}<div class="row"><a class="btn main" href="${esc(viewUrl(key, version))}" download>Download</a>${f.view === "pdf" ? `<a class="btn" href="${esc(viewUrl(key, version, 1))}" target="_blank" rel="noopener">Open</a>` : ""}${ME.s3Port && !version ? btn("filelink", "Copy link", "", key) : ""}${change}</div>
${preview(f, version)}
${facts([["Place", esc(plain(`${F.bucket}/${key}`))], ["Size", `${size(f.size)}${Number(f.size) < 1000 ? "" : ` (${num(f.size)} bytes)`}`], ["Type", esc(f.type)], ["Stored", f.at.toLocaleString("en-GB")], ["ETag", `<code>${esc(f.etag)}</code>`], f.headers.length && ["Headers", pairList(f.headers)], f.meta.length && ["Own words", pairList(f.meta)], f.tags.length && ["Tags", pairList(f.tags)]])}
${open ? `<section><h3>Public address</h3>${ME.s3Port ? `<p class="help">Anyone can read this file here, without a key or a link:</p>${copy(publicUrl(key))}` : '<p class="help">Anyone could read this file, but the server runs without --s3.</p>'}</section>` : ""}
<div id="olds"></div>
${ME.s3Port || version ? "" : '<p class="help">Links for others need the option --s3. The tab "Connect" on the page Buckets says how.</p>'}`, tr);
  if (f.view === "text") loadText(key, version, Number(f.size));
  if (versions) await loadOlds(key, version || "now");
}

// ---- older versions and deleted files ----
/** The versions of a file in its panel, the newest first. `now`: the one that is open. */
async function loadOlds(key, now, after) {
  const box = $("#olds"), r = await askFiles("versions", { bucket: F.bucket, key, ...after && { after } });
  if (!box?.isConnected) return;
  const row = v => {
    const here = now === "now" ? v.latest && !v.gone : v.version === now, id = JSON.stringify([key, v.version]);
    return `<div class="did"><div class="row"><b>${v.at.toLocaleString("en-GB")}</b><span>${v.gone ? "Deleted" : size(v.size)}</span>${v.latest && !v.gone ? state("ok", "The file now") : ""}${here ? '<span class="help">Shown above</span>' : ""}</div>${here ? "" : `<div class="row">${v.gone ? "" : v.latest ? btn("file", "Look", "small", key) : btn("oldfile", "Look", "small", id) + `<a class="btn small" href="${esc(viewUrl(key, v.version))}" download>Download</a>`}${F.writes && !v.latest && !v.gone ? btn("bringback", "Bring back", "small", id) : ""}${F.writes && !v.latest ? btn("endversion", "Delete", "small danger", id) : ""}</div>`}</div>`;
  };
  $(".more", box)?.remove();
  if (!after) box.innerHTML = "<section><h3>Versions</h3></section>";
  $("section", box).insertAdjacentHTML("beforeend", r.files.map(row).join("") + (r.after ? `<div class="more">${btn("moreolds", "Show more", "small", JSON.stringify([key, now, r.after]))}</div>` : ""));
}
/** The panel of a file that was deleted. */
async function openGone(key, tr) {
  openSide(esc(plain(fileName(key))), `${alert("<b>This file was deleted.</b> Its versions are kept.", "info")}<div class="row">${F.writes ? btn("undelete", "Bring back", "main", key) : ""}</div>${facts([["Place", esc(plain(`${F.bucket}/${key}`))]])}<div id="olds"></div>`, tr);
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
/** The work on many files that goes on now, or its end. */
function workBar() {
  const w = F.work;
  if (!w) return "";
  return `<section class="ups"><div class="head"><div class="how">${w.over ? state(w.wrong ? "bad" : "ok", esc(w.text())) : `<span>${esc(w.text())}</span>`}</div>${w.over ? btn("clearwork", "Close", "small") : btn("stopwork", "Stop", "small")}</div>${w.wrong ? `<p>${esc(plain(w.wrong))}</p>` : ""}${w.stayed?.length ? `<p>${w.stayed.length === 1 ? "This one stayed, as there is a file of its name" : `${num(w.stayed.length)} stayed, as there are files of their names`} already:</p>${samples10(w.stayed)}` : ""}</section>`;
}
/** Goes on with something in steps, each of which the server ends within some seconds. `step` gives false when nothing is left. */
async function workOn(w, step) {
  if (F.work && !F.work.over) throw Error("Something else is still going on. Wait until it has ended, or stop it.");
  F.work = w; put("work", workBar());
  try { while (!w.stop && await step()) put("work", workBar()) } catch (e) { w.wrong = e.message }
  w.over = true;
  F.picked.clear();
  if (where() === "files" && F.tab === "files" && !dlg.open && side.hidden) await newFolder();
  put("work", workBar());
}
/** Takes files and folders to another place. `all`: [{ keys or prefix, base, to }]. */
function carry(bucket, toBucket, all, moves, over) {
  const w = { files: 0, bytes: 0, stayed: [], text: () => `${many(w.files, "file")} ${moves ? "moved" : "copied"}${w.bytes ? `, ${size(w.bytes)}` : ""}${w.over ? w.stop ? ". Stopped" : "" : " so far"}.` };
  const todo = all.filter(t => t.prefix || t.keys.length);
  return workOn(w, async () => {
    const t = todo[0], r = await askFiles("carry", { bucket, toBucket, base: t.base, to: t.to, moves, over, ...t.prefix ? { prefix: t.prefix, after: t.after || "" } : { keys: t.keys.slice(0, 1000) } });
    w.files += Number(r.files); w.bytes += Number(r.bytes); w.stayed.push(...r.stayed);
    if (t.prefix ? r.next : t.keys.length > r.n) { if (t.prefix) t.after = r.next; else t.keys = t.keys.slice(r.n) } else todo.shift();
    return todo.length;
  });
}
function askPlace(keys, folders, moves) {
  const bucket = F.bucket, base = listBase(), one = keys.length + folders.length === 1, name = keys[0] || folders[0], n = keys.length + folders.length;
  const buckets = `<label>Bucket<select name="to">${F.buckets.map(b => `<option ${b.name === bucket ? "selected" : ""}>${esc(b.name)}</option>`).join("")}</select></label>`;
  const what = one ? esc(plain(fileName(name))) : folders.length ? `${num(n)} entries` : many(n, "file");
  ask(`${moves ? "Move" : "Copy"} ${what}`, `${one ? "" : samples10([...folders, ...keys])}${buckets}<label>${one ? folders.length ? "New name, with the folders before it" : "New name, with its folder" : "Folder"}<input name="name" value="${esc(one ? name.replace(/\/$/, "") : base.replace(/\/$/, ""))}" autocomplete="off" spellcheck="false" ${one ? "required" : ""}>${one ? "" : '<span class="help">Leave it empty for no folder.</span>'}</label>
<label class="check"><input type="checkbox" name="over"><span>Replace files that are there already<span class="help">Without this they stay, and so do the files that would take their place.</span></span></label>${moves ? '<p class="help">Links to the old name end, and programs have to ask for the new one.</p>' : ""}`, moves ? "Move" : "Copy", async f => {
    const to = f.get("name").trim().replace(/^\/+/, ""), toBucket = f.get("to"), over = !!f.get("over"), dir = to.replace(/\/+$/, "") && to.replace(/\/+$/, "") + "/";
    if (one && !dir) throw Error("Give it a name.");
    if (toBucket === bucket && (one ? to.replace(/\/+$/, "") === name.replace(/\/$/, "") : dir === base)) throw Error("This is where it is already. Choose another name, folder or bucket.");
    const all = !one ? [{ keys, base, to: dir }, ...folders.map(prefix => ({ prefix, base, to: dir }))] : folders.length ? [{ prefix: name, base: name, to: dir }] : [{ keys, base: name, to }];
    closeSide();
    carry(bucket, toBucket, all, moves, over).catch(e => say(e.message));
  });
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
const fetchFrom = url => { const a = document.createElement("a"); a.href = url; a.download = ""; a.click() };

// ---- links ----
const LINK_TIMES = [[900, "15 minutes"], [3600, "1 hour"], [86400, "1 day"], [604800, "7 days"]];
/** A link to a file, or with `stores` one that takes a file from whoever has it. */
async function askLink(key, stores) {
  const bucket = F.bucket, all = await askS3Keys("list").catch(e => { throw e.code === 13 ? new Refused("Links are signed with a key, and your user may not see keys. Someone with the role root or userAdminAnyDatabase can make links.", 0) : e });
  const keys = all.keys.filter(k => s3KeyOpen(k) && k.access.some(a => (a.bucket == null || a.bucket === bucket) && (!stores || a.level !== "read")));
  if (!keys.length) return ask("A link needs a key", `<p>A link is signed with a key that may ${stores ? "store files in" : "read"} ${esc(bucket)}, and there is none. Make one in the tab Keys.</p>`, "Go to Keys", () => { FILE_ACTS.ftab("keys") });
  ask(stores ? "Link for uploading" : "Link to this file", `<p>${stores ? "Whoever has the link can store one file under this name, without a sign-in, until it ends. If there is one already, it is replaced." : "Whoever has the link can get the file, without a sign-in, until it ends."}</p>${stores ? `<label>Name of the file, with its folder<input name="key" value="${esc(F.folder)}" autocomplete="off" spellcheck="false" required></label>` : ""}<label>Holds for<select name="seconds">${LINK_TIMES.map(([s, t]) => `<option value="${s}" ${s === 3600 ? "selected" : ""}>${t}</option>`).join("")}</select></label><label>Signed with key<select name="id">${keys.map(k => `<option value="${esc(k.id)}">${esc(plain(k.label || k.id))}${k.from?.length ? " (only from some addresses)" : ""}</option>`).join("")}</select><span class="help">The link ends at once if this key is stopped, renewed or deleted.</span></label>`, "Make link", async f => {
    const name = stores ? f.get("key").trim() : key;
    if (stores && (!name || name.endsWith("/"))) throw Error("Give the file a name.");
    const url = s3Url(), r = await askFiles("link", { bucket, key: name, id: f.get("id"), seconds: +f.get("seconds"), host: url.replace(/^https?:\/\//, ""), stores }), link = url + r.link;
    ask("The link", `<p>It holds for ${LINK_TIMES.find(t => t[0] === +f.get("seconds"))[1]}.</p>${copy(link)}${stores ? `<section><h3>In a terminal</h3>${copy(`curl -T photo.jpg "${link}"`)}</section><p class="help">A web page sends the file with the method PUT. It needs a rule for its address first (CORS), in the settings of the bucket.</p>` : ""}`, "Close", () => {});
    $(".end [data-act=cancel]", dlg).remove();
  });
}

const ONE_FILE_ACTS = {
  file: (key, tr) => openFile(key, tr),
  gonefile: (key, tr) => openGone(key, tr),
  oldfile: a => { const [key, version] = JSON.parse(a); return openFile(key, null, version) },
  moreolds: a => loadOlds(...JSON.parse(a)),
  goners: () => { const gone = !F.gone; openFolder(F.folder); F.gone = gone; return newFolder() },
  bringback: async a => { const [key, version] = JSON.parse(a); await askFiles("bringBack", { bucket: F.bucket, key, version }); await newFolder(); say("It is the file now. What was there before is an older version."); await openFile(key) },
  endversion: a => { const [key, version] = JSON.parse(a); ask("Delete this version?", `<pre>${esc(plain(key))}</pre><p>This version can't be brought back then. The others stay.</p>`, "Delete version", async () => { await askFiles("endVersion", { bucket: F.bucket, key, version }); await newFolder(); say("Version deleted.") }, "danger") },
  undelete: async key => { const r = await askFiles("undelete", { bucket: F.bucket, keys: [key] }); await newFolder(); say(r.n ? "The file is there again." : "There is nothing to bring back: it is there already, or no version of it is left.") },
  undeletes: () => {
    const bucket = F.bucket, keys = [...F.picked], w = { n: 0, text: () => `${many(w.n, "file")} brought back${w.over ? w.stop ? ". Stopped" : "" : " so far"}.` };
    return workOn(w, async () => { w.n += (await askFiles("undelete", { bucket, keys: keys.splice(0, 50) })).n; return keys.length });
  },
  astext: a => { const [key, version, bytes] = JSON.parse(a); return loadText(key, version, bytes) },
  editfile: editFile,
  addpair: (kind, b) => b.parentNode.insertAdjacentHTML("beforebegin", pairRow(kind)),
  movefile: key => askPlace([key], [], true), copyfile: key => askPlace([key], [], false),
  movefiles: () => askPlace(pickedKeys(), pickedFolders(), true), copyfiles: () => askPlace(pickedKeys(), pickedFolders(), false),
  delfile: key => { const kept = F.keeps === "on"; ask("Delete this file?", `<pre>${esc(plain(key))}</pre><p>${kept ? "Its versions stay, and it can be brought back." : "This can't be undone."}</p>`, "Delete file", async () => { const r = await askFiles("remove", { bucket: F.bucket, keys: [key] }); F.picked.delete(key); await newFolder(); say(r.n ? "File deleted." : "It had been deleted already.") }, "danger") },
  delfiles: () => askDelete(pickedKeys(), pickedFolders()),
  zipfiles: async () => {
    const keys = pickedKeys(), folders = pickedFolders();
    if (keys.length === 1 && !folders.length) return fetchFrom(fileUrl(keys[0]));
    const r = await askFiles("zip", { bucket: F.bucket, base: listBase(), keys, folders });
    fetchFrom(`/file?zip=${r.id}`); say(`A zip with ${many(r.n, "file")}, ${size(r.size)}.`);
  },
  stopwork: () => { F.work.stop = true }, clearwork: () => { F.work = null; put("work", "") },
  filelink: key => askLink(key, false), uplink: () => askLink("", true),
};

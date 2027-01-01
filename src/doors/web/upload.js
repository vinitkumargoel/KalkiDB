"use strict";
// Uploading on the page "Files". Large files go in parts, so that a line that breaks costs one part: the rest goes on where it stopped,
// also after the tab was closed, once the same file is chosen again. src/doors/dashboard/stored/parts.rs answers.

/** Requests at a time; files of up to `whole` bytes go in one, others in parts of at least `part`; so often a part is tried again. */
const UP = { slots: 3, whole: 32 * 2 ** 20, part: 16 * 2 ** 20, most: 9000, tries: 7, pause: 1000 };
/** `small`: only the head of the uploads is shown. `marks`: [when, how much had been sent by then], for the speed. `shows`: a timer. */
Object.assign(UP, { small: false, sent: 0, marks: [], shows: 0 });
let upIds = 0;

const UPSTATE = { waits: () => '<span class="help">Waiting</span>', runs: u => `<span class="help">${u.breaks ? "Trying again" : `${u.size ? Math.floor(100 * u.sent / u.size) : 100}%`}</span>`, done: () => state("ok", "Stored"), failed: u => state("bad", esc(u.why)), stopped: () => '<span class="help">Stopped</span>' };
const upsOpen = () => F.ups.filter(u => u.state === "waits" || u.state === "runs");
const upRow = u => { const dir = u.key.slice(0, u.key.lastIndexOf("/") + 1), on = u.state === "waits" || u.state === "runs"; return `<div class="up is-${u.state}" data-up="${u.id}">${fileSign({ key: u.key, type: u.file?.type || u.type || "", size: 0 })}<div class="cut" title="${esc(plain(`${u.bucket}/${u.key}`))}"><span>${esc(plain(u.key.slice(dir.length)))}</span><span class="help">${size(u.size)} · ${esc(plain(`${u.bucket}/${dir}`))}</span></div><span class="how">${UPSTATE[u.state](u)}</span>${on ? signBtn("stopup", "close", "Stop", u.id, "ghost") : u.state === "failed" ? btn("retryup", u.upload ? "Go on" : "Try again", "small", u.id) : ""}${u.state === "runs" ? `<span class="meter">${bar(u.size ? 100 * u.sent / u.size : 100)}</span>` : ""}</div>` };
/** The uploads, in the corner of every page. Those on their way and those that failed come first: with thousands of files, the others only count. */
function uploads() {
  if (!F.ups.length) return "";
  const of = s => F.ups.filter(u => u.state === s), open = upsOpen().length, done = of("done").length, failed = of("failed").length, shown = [...of("runs"), ...of("failed"), ...of("waits"), ...of("stopped"), ...of("done").reverse()].slice(0, 6);
  return `<section class="ups ${UP.small ? "less" : ""}" aria-label="Uploads"><div class="head"><div><h2>${open ? `Uploading ${many(open, "file")}` : failed ? `${many(failed, "upload")} failed` : done ? "Uploads finished" : "Uploads stopped"}</h2><p class="help"><span>${num(done)} of ${many(F.ups.length, "file")} stored${failed && open ? `, ${num(failed)} failed` : ""}</span><span id="upspeed">${upSpeed()}</span></p></div><div class="row">${open > 1 ? btn("stopups", "Stop all", "small") : ""}${signBtnWith(`aria-expanded="${!UP.small}"`, "lessups", UP.small ? "up" : "down", UP.small ? "Show the files" : "Show less", "", "ghost")}${open ? "" : signBtn("clearups", "close", "Close", "", "ghost")}</div></div>${open ? `<span class="meter all">${bar(upShare())}</span>` : ""}<div class="uplist" ${UP.small ? "hidden" : ""}>${shown.map(upRow).join("")}${F.ups.length > shown.length ? `<p class="help">And ${num(F.ups.length - shown.length)} more.</p>` : ""}</div></section>`;
}
const drawUps = () => put("ups", uploads());
const upShare = () => { const all = F.ups.filter(u => u.state !== "stopped" && u.state !== "failed"), whole = all.reduce((n, u) => n + u.size, 0); return whole ? 100 * all.reduce((n, u) => n + (u.state === "done" ? u.size : u.sent), 0) / whole : 0 };
/** How fast it goes, and how long it still takes, from what was sent in the last seconds. */
function upSpeed() {
  const [t, sent] = UP.marks[0] || [], open = upsOpen(), left = open.reduce((n, u) => n + u.size - u.sent, 0), s = (Date.now() - t) / 1000, rate = (UP.sent - sent) / s;
  return !open.length || !(s > 1) || rate < 1 ? "" : `, ${size(rate)}/s, ${left / rate < 1 ? "almost done" : `${left / rate < 90 ? `${Math.round(left / rate)} s` : left / rate < 5400 ? `${Math.round(left / rate / 60)} min` : `${num(left / rate / 3600, 1)} h`} left`}`;
}
// uploads, and work on many files, go on while other pages are open, so they have a place outside of them
const tray = Object.assign(document.createElement("div"), { id: "tray", innerHTML: '<div id="work" role="status"></div><div id="ups"></div>' });
document.body.append(tray);

/** Takes [name, File] pairs into the folder that is open. Asks first if that would replace files. */
async function addFiles(all) {
  const bucket = F.bucket, folder = F.folder, ups = all.map(([name, file]) => ({ id: ++upIds, bucket, key: folder + name, file, size: file.size, sent: 0, state: "waits", asks: new Set() }));
  if (!ups.length) return;
  const old = [];
  for (let i = 0; i < ups.length; i += 1000) old.push(...(await askFiles("there", { bucket, keys: ups.slice(i, i + 1000).map(u => u.key) })).keys);
  const begin = () => { if (!upsOpen().length) { F.ups = []; UP.marks = [] } F.ups.push(...ups); nextUploads() };
  if (!old.length) return begin();
  const kept = F.keeps === "on";
  ask(old.length === 1 ? "Replace this file?" : `Replace ${num(old.length)} files?`, `<pre>${esc(old.slice(0, 10).map(plain).join("\n"))}${old.length > 10 ? `\nand ${num(old.length - 10)} more` : ""}</pre><p>${old.length === 1 ? "It is" : "They are"} in ${esc(bucket)} already. ${kept ? "What is there now stays as an older version." : "What is there now is lost."}</p>`, "Replace", begin, "danger");
}
/** Fills the free places: first with parts of files that are on their way. */
function nextUploads() {
  let free = UP.slots - F.ups.reduce((n, u) => n + (u.state === "runs" ? Math.max(1, u.asks.size) : 0), 0);
  for (const u of F.ups) {
    if (u.state !== "runs" || !u.parts) continue;
    // (the first request of a file has a place already)
    for (const p of u.parts) { if (free <= 0 && u.asks.size) break; if (p.state) continue; if (u.asks.size) free--; sendPart(u, p) }
  }
  for (const u of F.ups) { if (free <= 0) break; if (u.state === "waits") { free--; u.state = "runs"; u.size > UP.whole ? beginParts(u) : sendWhole(u) } }
  drawUps();
}
function endUpload(u, state, why) {
  Object.assign(u, { state, why, breaks: false });
  if (state !== "failed") { u.type = u.file?.type; u.file = null }
  nextUploads();
  if (state === "done" && upsOpen().length && u.bucket === F.bucket && u.key.startsWith(F.folder) && !UP.shows) UP.shows = setTimeout(() => { UP.shows = 0; if ($("#fb") && !dlg.open && !popFrom) newFolder() }, 2000); // the list follows
  if (!upsOpen().length && F.ups.some(u => u.state === "done") && where() === "files" && F.tab === "files" && !dlg.open) { newFolder(); bucketChanged() }
}
/** Sends bytes as they are. `done` gets the status and the words of the answer; 0: there was none. */
function post(u, more, body, sent, done) {
  const r = new XMLHttpRequest(), end = (code, text) => { if (u.asks.delete(r)) done(code, text) }; // (fetch doesn't tell how much has been sent)
  u.asks.add(r);
  r.open("POST", `/file?bucket=${encodeURIComponent(u.bucket)}&key=${encodeURIComponent(u.key)}${more}&${asMe()}`);
  r.setRequestHeader("Content-Type", "application/octet-stream");
  r.upload.onprogress = e => sent(e.loaded);
  r.onload = () => end(r.status, r.responseText);
  r.onerror = () => end(0, "");
  r.send(body);
}
function showSent(u, n) {
  UP.sent += Math.max(0, Math.min(n, u.size) - u.sent);
  u.sent = Math.min(n, u.size); u.breaks = false;
  const now = Date.now(), row = $(`[data-up="${u.id}"]`), all = $("#ups .meter.all .bar");
  if (!(now - UP.marks.at(-1)?.[0] < 500)) { UP.marks = [...UP.marks.filter(m => now - m[0] < 6000), [now, UP.sent]]; put("upspeed", upSpeed()) }
  if (all) all.style.width = upShare() + "%";
  if (row && u.size && $(".bar", row)) { $(".bar", row).style.width = 100 * u.sent / u.size + "%"; $(".how", row).innerHTML = UPSTATE.runs(u) }
}
function sendWhole(u) {
  post(u, `&type=${encodeURIComponent(u.file.type)}`, u.file, n => showSent(u, n), (code, text) => code === 200 ? endUpload(u, "done") : endUpload(u, "failed", code ? text || "The server refused it." : "The connection ended before all was sent. If the server is running, its disk may be full, or the file changed meanwhile."));
}

// ---- in parts ----
/** What this browser remembers of an upload that has not ended: which one it is, and of which file. */
const upName = u => `upload:${u.bucket}/${u.key}`;
const recall = u => { try { const s = JSON.parse(localStorage.getItem(upName(u))); return s?.size === u.size && s.at === u.file.lastModified ? s : null } catch { return null } };
const remember = u => { try { u.upload ? localStorage.setItem(upName(u), JSON.stringify({ id: u.upload, part: u.part, size: u.size, at: u.file.lastModified })) : localStorage.removeItem(upName(u)) } catch { /* it can only not go on after the tab is closed */ } };
const upAsk = (u, what, more = {}) => askFiles(what, { bucket: u.bucket, key: u.key, id: u.upload, ...more });
async function beginParts(u) {
  u.parts = null;
  try {
    const old = recall(u);
    let there = null;
    if (old) { u.upload = old.id; u.part = old.part; there = (await upAsk(u, "parts")).parts }
    if (!there) {
      u.part = Math.max(UP.part, Math.ceil(u.size / UP.most / 2 ** 20) * 2 ** 20);
      u.upload = (await askFiles("begin", { bucket: u.bucket, key: u.key, type: u.file.type })).id;
    }
    if (u.state !== "runs") { if (!there) upAsk(u, "giveUp").catch(() => {}); return } // it was stopped meanwhile
    remember(u);
    const have = new Map((there || []).map(p => [p.n, Number(p.size)]));
    u.parts = Array.from({ length: Math.ceil(u.size / u.part) }, (_, i) => { const from = i * u.part, to = Math.min(u.size, from + u.part), done = have.get(i + 1) === to - from; return { n: i + 1, from, to, state: done ? "done" : "", sent: done ? to - from : 0, tries: 0 } });
    if (have.size) say(`Going on with ${plain(fileName(u.key))} where it stopped.`);
    showSent(u, u.parts.reduce((n, p) => n + p.sent, 0));
    if (u.parts.every(p => p.state === "done")) return endParts(u);
    nextUploads();
  } catch (e) { if (u.state === "runs") endUpload(u, "failed", e.message) }
}
function sendPart(u, p) {
  p.state = "runs";
  const sum = () => u.parts.reduce((n, p) => n + p.sent, 0);
  post(u, `&upload=${u.upload}&part=${p.n}`, u.file.slice(p.from, p.to), n => { p.sent = Math.min(n, p.to - p.from); showSent(u, sum()) }, (code, text) => {
    if (u.state !== "runs") return;
    if (code === 200) { p.state = "done"; p.sent = p.to - p.from; showSent(u, sum()); return u.parts.every(p => p.state === "done") ? endParts(u) : nextUploads() }
    p.sent = 0;
    if (!code && ++p.tries <= UP.tries) { // the line broke: again after a while, each time a longer one
      p.state = "breaks"; showSent(u, sum()); u.breaks = true; drawUps();
      return void setTimeout(() => { if (u.state === "runs" && p.state === "breaks") { p.state = ""; nextUploads() } }, Math.min(30000, UP.pause * 2 ** (p.tries - 1)));
    }
    p.state = "";
    failParts(u, code ? text || "The server refused it." : "The connection breaks again and again. What has come is kept for some days.");
  });
}
function failParts(u, why) { cutUpload(u); endUpload(u, "failed", why) }
async function endParts(u) {
  for (let i = 0; ; i++) {
    try { await upAsk(u, "end", { size: u.size }); break } catch (e) {
      if (u.state !== "runs") return;
      if (e.code !== "gone" || i >= UP.tries) return failParts(u, e.message);
      await new Promise(r => setTimeout(r, Math.min(30000, UP.pause * 2 ** i)));
    }
  }
  if (u.state === "stopped") return;
  u.upload = null; remember(u); endUpload(u, "done");
}
/** Ends the requests of a file, and nobody hears of it. */
function cutUpload(u) { const all = [...u.asks]; u.asks.clear(); all.forEach(r => r.abort()) }
function stopUpload(u) {
  if (u.state !== "runs" && u.state !== "waits") return;
  cutUpload(u);
  u.state = "stopped";
  if (u.upload) { upAsk(u, "giveUp").catch(() => {}); u.upload = null; remember(u) }
  u.file = null;
}

// ---- choosing and dropping ----
/** All files that were dropped, also those in folders, each with its path. */
async function dropped(items) {
  const all = [], walk = async (e, at) => {
    if (e.isFile) return void all.push([at + e.name, await new Promise((ok, no) => e.file(ok, no))]);
    const r = e.createReader();
    for (let part; (part = await new Promise((ok, no) => r.readEntries(ok, no))).length;) for (const x of part) await walk(x, at + e.name + "/");
  };
  // (all are asked for before the first wait: after it the browser gives none)
  for (const [e, f] of [...items].filter(i => i.kind === "file").map(i => [i.webkitGetAsEntry?.(), i.getAsFile()])) if (e) await walk(e, ""); else if (f) all.push([f.name, f]);
  return all;
}
const takesDrops = e => where() === "files" && e.dataTransfer?.types.includes("Files");
const mayDrop = () => F.tab === "files" && F.bucket && F.writes && !F.gone && !dlg.open;
document.addEventListener("dragover", e => { if (!takesDrops(e)) return; e.preventDefault(); e.dataTransfer.dropEffect = mayDrop() ? "copy" : "none"; if (mayDrop()) $("main").classList.add("drop") });
document.addEventListener("dragleave", e => { if (!e.relatedTarget) $("main")?.classList.remove("drop") });
document.addEventListener("drop", e => {
  if (!takesDrops(e)) return;
  e.preventDefault(); $("main").classList.remove("drop");
  if (mayDrop()) dropped(e.dataTransfer.items).then(addFiles).catch(e => say(e.message || "These files can't be read."));
});
addEventListener("beforeunload", e => { if (upsOpen().length || F.work && !F.work.over) e.preventDefault() });

const UPLOAD_ACTS = {
  upload: () => { const i = document.createElement("input"); i.type = "file"; i.multiple = true; i.onchange = () => addFiles([...i.files].map(f => [f.name, f])).catch(e => say(e.message)); i.click() },
  stopup: a => { stopUpload(F.ups.find(u => u.id === +a)); nextUploads() },
  stopups: () => { F.ups.filter(u => u.state === "waits").forEach(stopUpload); F.ups.forEach(stopUpload); drawUps() },
  retryup: a => { const u = F.ups.find(u => u.id === +a); Object.assign(u, { state: "waits", sent: 0, parts: null }); nextUploads() },
  lessups: () => { UP.small = !UP.small; drawUps(); $("[data-act=lessups]")?.focus() },
  upfolder: () => { const i = document.createElement("input"); i.type = "file"; i.webkitdirectory = true; i.onchange = () => addFiles([...i.files].map(f => [f.webkitRelativePath || f.name, f])).catch(e => say(e.message)); i.click() },
  clearups: () => { F.ups = []; put("ups", "") },
};

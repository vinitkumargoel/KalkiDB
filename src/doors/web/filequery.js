"use strict";
// Questions in SQL about one file, from its panel on the page Files. src/doors/dashboard/stored/query.rs answers. Its names begin with fq.

/** The file that is asked about, and the turn: an old answer must not take the place of a newer one. */
const FQ = { key: "", version: "", turn: 0 };
const fqMay = key => /\.(csv|tsv|json|jsonl|ndjson)(\.gz)?$/i.test(key);
const FQ_FORMATS = { csv: "CSV", lines: "JSON, one record a line", document: "JSON, one document" }, FQ_SIGNS = { ",": "Comma", ";": "Semicolon", "\t": "Tab", "|": "Line |" };
/** What the file seems to be, by its name and by what its panel shows of it. */
function fqGuess(key) {
  const kind = key.replace(/\.gz$/i, "").split(".").pop().toLowerCase(), text = $("#look pre")?.textContent.trimStart() || "", first = text.split("\n", 1)[0];
  if (/^[ct]sv$/.test(kind)) return { format: "csv", by: kind === "tsv" ? "\t" : Object.keys(FQ_SIGNS).reduce((a, b) => first.split(b).length > first.split(a).length ? b : a), from: "S3Object" };
  return { format: kind === "json" ? "document" : "lines", by: ",", from: kind === "json" && text[0] === "[" ? "S3Object[*][*]" : "S3Object" };
}
function fqOpen(key, version) {
  const g = fqGuess(key), pick = (name, all, now) => `<select id="fq-${name}">${Object.entries(all).map(([k, t]) => `<option value="${esc(k)}" ${k === now ? "selected" : ""}>${t}</option>`).join("")}</select>`;
  Object.assign(FQ, { key, version });
  dlg.className = "fq-dlg";
  dlg.innerHTML = `<div class="head"><div><h2>Query ${esc(plain(fileName(key)))}</h2><p class="help">SQL as S3 Select has it: SELECT, WHERE, LIMIT, COUNT, SUM, AVG, MIN and MAX.</p></div>${signBtn("cancel", "close", "Close", "", "ghost")}</div>
<div class="fq-ask"><textarea id="fq-sql" class="mono" rows="3" spellcheck="false" autocomplete="off" aria-label="SQL">SELECT * FROM ${g.from} s LIMIT 100</textarea>
<div class="row fq-how"><label>Read as${pick("format", FQ_FORMATS, g.format)}</label><label class="fq-csv">Between fields${pick("by", FQ_SIGNS, g.by)}</label><label class="check fq-csv"><input type="checkbox" id="fq-head" checked><span>First line has the names</span></label><button type="button" class="main signed" data-act="fqrun" data-tip="Ctrl Enter">${sign("play")}Run</button></div></div>
<div id="fq-got" class="fq-got" role="status" tabindex="0"></div>`;
  dlg.showModal(); fqFits();
  const e = $("#fq-sql"); e.focus(); e.setSelectionRange(e.value.length, e.value.length);
  return fqRun();
}
const fqFits = () => $$(".fq-csv", dlg).forEach(e => e.hidden = $("#fq-format").value !== "csv");
/** A number that is longer than JavaScript can hold stays as it is written. */
const fqRow = t => JSON.parse(t, (_, v, c) => typeof v === "number" && c?.source && String(v) !== c.source ? c.source : v);
function fqTable(r) {
  const rows = r.rows.map(fqRow), names = [...new Set(rows.flatMap(Object.keys))].slice(0, 100), text = v => v == null ? "" : typeof v === "object" ? JSON.stringify(v) : String(v), right = names.map(n => rows.some(x => x[n] != null) && rows.every(x => x[n] == null || isNumber(text(x[n]))));
  const how = `${r.late ? "Stopped after 20 seconds. " : ""}${r.more ? `The first ${many(rows.length, "row")}` : many(rows.length, "row")}, ${size(r.read)} of ${size(r.size)} read.`;
  return `<p class="help">${how}</p>${rows.length ? `<div class="csv"><table><thead><tr>${names.map((n, i) => `<th class="${right[i] ? "n" : ""}">${esc(plain(n))}</th>`).join("")}</tr></thead><tbody>${rows.map(x => `<tr>${names.map((n, i) => `<td class="${right[i] ? "n" : ""}" title="${esc(plain(text(x[n])))}">${x[n] === null ? '<span class="help">null</span>' : esc(plain(text(x[n])))}</td>`).join("")}</tr>`).join("")}</tbody></table></div>` : ""}`;
}
async function fqRun() {
  const mine = ++FQ.turn, box = $("#fq-got"), slow = setTimeout(() => { if (box.isConnected && mine === FQ.turn) box.innerHTML = '<p class="help">Reading the file.</p>' }, 300);
  let html;
  try { html = fqTable(await askFiles("query", { bucket: F.bucket, key: FQ.key, ...FQ.version && { version: FQ.version }, sql: $("#fq-sql").value, format: $("#fq-format").value, by: $("#fq-by").value, head: $("#fq-head").checked })) }
  catch (e) { html = alert(esc(plain(e.message)), "bad") }
  clearTimeout(slow);
  if (box.isConnected && mine === FQ.turn) box.innerHTML = html;
}
document.addEventListener("keydown", e => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && e.target.closest?.(".fq-dlg")) { e.preventDefault(); fqRun() } });
document.addEventListener("change", e => {
  if (e.target.id !== "fq-format") return;
  fqFits(); // (what was not written by the person goes along with the format)
  if (e.target.value === "csv") $("#fq-sql").value = $("#fq-sql").value.replace("S3Object[*][*]", "S3Object");
});
Object.assign(ACT, { fqopen: a => fqOpen(...JSON.parse(a)), fqrun: () => fqRun() });

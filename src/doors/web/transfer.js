"use strict";
// Documents from and to files, on the page Collections: importing JSON and CSV, and exporting as many documents as there are.
// A file is read and written in pieces, so that its size doesn't matter. Its two names for the other scripts are exportDocs and importDocs.

let exportDocs, importDocs;
{
/** A request to the server holds at most this many documents, and about this many bytes. */
const MOST_AT_ONCE = 1000, BYTES_AT_ONCE = 4e6, LONGEST_TEXT = 48e6;
const progress = text => `<div class="t-progress" role="status"><span class="meter">${bar(0)}</span><p class="help">${text}</p></div>`;
/** `share` of 0 to 1, or null if how much there will be isn't known. */
const tell = (box, text, share) => { if (!box.isConnected) return; $("p", box).textContent = text; $(".meter", box).hidden = share == null; if (share != null) $(".bar", box).style.width = `${Math.min(100, 100 * share)}%` };

// ---- export ----
/** Extended JSON, which other programs can read. */
function strict(v) {
  if (v === null || typeof v === "string" || typeof v === "boolean") return JSON.stringify(v);
  if (typeof v === "bigint") return `{"$numberLong":"${v}"}`;
  if (typeof v === "number" || v instanceof Double) {
    const n = Number(v.valueOf()), whole = `{"$numberDouble":"${Object.is(n, -0) ? "-0.0" : Number.isInteger(n) && Math.abs(n) < 1e21 ? n + ".0" : n}"}`;
    return !Number.isFinite(n) || Object.is(n, -0) || v instanceof Double ? whole : String(n);
  }
  if (v instanceof Id) return `{"$oid":"${v.hex}"}`;
  if (v instanceof Date) return `{"$date":"${v.toISOString()}"}`;
  if (v instanceof Decimal) return `{"$numberDecimal":"${v.text}"}`;
  if (Array.isArray(v)) return `[${v.map(strict).join(",")}]`;
  if (v instanceof Map) return `{${[...v].map(([n, x]) => `${JSON.stringify(n)}:${strict(x)}`).join(",")}}`;
  const rest = others(v);
  if (rest) return rest;
  if (v.type === 5) return `{"$binary":{"base64":"${base64(v.bytes.subarray(5))}","subType":"${v.bytes[4].toString(16).padStart(2, "0")}"}}`;
  if (v.type === 11) { const [p, f] = text8.decode(v.bytes).split("\0"); return `{"$regularExpression":{"pattern":${JSON.stringify(p)},"options":${JSON.stringify(f)}}}` }
  if (v.type === 17) { const w = new DataView(v.bytes.buffer, v.bytes.byteOffset); return `{"$timestamp":{"t":${w.getUint32(4, true)},"i":${w.getUint32(0, true)}}}` }
  return v.type === 255 ? '{"$minKey":1}' : v.type === 127 ? '{"$maxKey":1}' : JSON.stringify(show(v));
}
/** The old types that hardly anybody uses, and times that a Date can't hold. Nothing: it is none of these, or can't be written so. */
function others({ type, bytes }) {
  const view = new DataView(bytes.buffer, bytes.byteOffset), text = at => JSON.stringify(text8.decode(bytes.subarray(at + 4, at + 3 + view.getInt32(at, true))));
  try {
    switch (type) {
      case 6: return '{"$undefined":true}';
      case 9: return `{"$date":{"$numberLong":"${view.getBigInt64(0, true)}"}}`;
      case 12: return `{"$dbPointer":{"$ref":${text(0)},"$id":{"$oid":"${hex(bytes.subarray(-12))}"}}}`;
      case 13: return `{"$code":${text(0)}}`;
      case 14: return `{"$symbol":${text(0)}}`;
      case 15: {
        const scope = bytes.subarray(8 + view.getInt32(4, true)), whole = joined(words32(scope.length + 8), [3, 115, 0], scope, [0]);
        return `{"$code":${text(4)},"$scope":${strict(decode(whole, ["s"]).s)}}`;
      }
    }
  } catch { /* text that is no UTF-8 */ }
}
/** A value as it stands in a cell of CSV. */
const cellOf = v => v == null ? "" : typeof v === "string" ? harmless(v) : v instanceof Id ? v.hex : v instanceof Date ? v.toISOString() : v instanceof Decimal ? v.text : typeof v === "bigint" || typeof v === "boolean" ? String(v) : show(v);
/** A text that a spreadsheet would take for a formula gets a ' before it, which makes it a text there too. An import takes it away again. */
const harmless = s => /^'*[=+\-@\t\r]/.test(s) ? `'${s}` : s, asItWas = s => /^'+[=+\-@\t\r]/.test(s) ? s.slice(1) : s;
const quoted = s => /[",\n\r]/.test(s) ? `"${s.replaceAll('"', '""')}"` : s;
/** Takes documents, batch by batch, and makes the file of them. Each batch becomes a Blob, which the browser may keep on the disk. */
function writer(form) {
  const parts = [], columns = new Map();
  let count = 0;
  return {
    add(docs) {
      if (!docs.length) return;
      if (form === "json") parts.push(new Blob([(count ? ",\n" : "") + docs.map(strict).join(",\n")]));
      else {
        for (const d of docs) for (const k of d.keys()) if (!columns.has(k)) columns.set(k, columns.size);
        const names = [...columns.keys()];
        // a later batch may bring new columns, and the rows before it then need more cells: that is known only at the end
        parts.push(new Blob([JSON.stringify(docs.map(d => names.map(k => quoted(cellOf(d.get(k))))))]));
      }
      count += docs.length;
    },
    async file() {
      if (form === "json") return new Blob(["[\n", ...parts, "\n]\n"], { type: "application/json" });
      const n = columns.size, out = [[...columns.keys()].map(k => quoted(harmless(k))).join(",") + "\n"];
      for (const part of parts) out.push(new Blob([JSON.parse(await part.text()).map(row => row.join(",") + ",".repeat(n - row.length) + "\n").join("")]));
      return new Blob(out, { type: "text/csv" });
    },
    get count() { return count },
  };
}
/** `how`: "json" or "csv" for the documents `shown`, with " all" for every document that matches the filter.
 *  `of`: { at, count } of another collection than the one that is shown, which is exported whole. */
exportDocs = async (how, shown, of) => {
  const [form, which] = how.split(" "), [db, coll] = of ? refs(of.at) : [S.db, S.coll], name = `${`${db}.${coll}`.replace(/[^\w.-]/g, "_")}.${form}`, out = writer(form), filter = of ? "" : S.filter, sort = of ? "" : S.sort;
  const save = async () => { saveAs(await out.file(), name); say(`${many(out.count, "document")} exported.`) };
  if (which !== "all") { out.add(shown); return save() }
  const total = filter ? null : Number(of ? of.count : D.stats?.count) || null;
  say("Reading the documents.");
  let { id, firstBatch } = (await cmd(db, { find: coll, filter: parseDoc(filter), sort: parseDoc(sort), batchSize: MOST_AT_ONCE, allowDiskUse: true })).cursor;
  out.add(firstBatch);
  if (!Number(id)) return save();
  // there is more than one batch, so it may take a while: it says how far it is, and can be stopped
  let stopped = false, box;
  ask("Export documents", progress("Reading the documents."), "Export", () => {}, "main");
  $(".end button:last-child", dlg).hidden = true; $(".end [data-act=cancel]", dlg).focus(); box = $(".t-progress", dlg);
  const stop = () => stopped = true;
  dlg.addEventListener("close", stop, { once: true });
  try {
    while (Number(id) && !stopped) {
      tell(box, total ? `${num(out.count)} of ${many(total, "document")} read.` : `${many(out.count, "document")} read.`, total && out.count / total);
      const r = answered(await api("command", { getMore: id, collection: coll, batchSize: MOST_AT_ONCE, $db: db }, ["nextBatch"])).cursor;
      id = r.id; out.add(r.nextBatch);
    }
    if (stopped) { if (Number(id)) await may(cmd(db, { killCursors: coll, cursors: [id] })); return say("Export stopped. No file was saved.") }
    tell(box, "Making the file.", null);
    await save();
  } finally {
    dlg.removeEventListener("close", stop);
    if (box.isConnected) dlg.close();
  }
};

V.collections.strict = strict; // the tests look at it

// ---- reading a file ----
/** The text of a file, piece by piece. `read` counts the bytes so far. */
async function* textOf(file, read) {
  const from = file.stream().getReader(), decoder = new TextDecoder("utf-8", { fatal: true });
  try {
    for (;;) {
      const { done, value } = await from.read();
      let text;
      try { text = done ? decoder.decode() : decoder.decode(value, { stream: true }) } catch { throw Error("This file is not text in UTF-8.") }
      if (value) read.bytes += value.length;
      if (text) yield text;
      if (done) return;
    }
  } finally { from.cancel().catch(() => {}) }
}
/** The documents of a JSON file as their texts: of one list, or one after another as in JSON Lines. */
async function* jsonTexts(file, read) {
  let parts = [], held = 0, deep = 0, quote = "", escaped = false, list = null, ended = false, comma = false, count = 0;
  const bad = why => { throw Error(`${why} ${count ? `This is after document ${num(count)}.` : "This is at the start of the file."}`) };
  for await (const text of textOf(file, read)) {
    let from = 0;
    for (let i = 0; i < text.length; i++) {
      const c = text[i];
      if (quote) {
        if (escaped) escaped = false; else if (c === "\\") escaped = true; else if (c === quote) quote = "";
      } else if (deep) {
        if (c === '"' || c === "'") quote = c; else if (c === "{" || c === "[") deep++;
        else if ((c === "}" || c === "]") && !--deep) {
          parts.push(text.slice(from, i + 1));
          count++; yield parts.join("");
          parts = []; held = 0; comma = false;
        }
      } else if (c === "{") {
        if (ended) bad("There is text after the end of the list.");
        if (list && count && !comma) bad("A comma is missing.");
        list ??= false; deep = 1; from = i;
      } else if (c === "[" && list === null) list = true;
      else if (c === "]" && list && !ended && !comma) ended = true;
      else if (c === "," && list && !ended && count && !comma) comma = true;
      else if (!/\s/.test(c)) bad(list === null ? "A JSON file has to start with { or [." : `There is a ${c} where a document should start.`);
    }
    if (deep) {
      parts.push(text.slice(from)); held += text.length - from;
      if (held > LONGEST_TEXT) bad("A document here is larger than the database takes.");
    }
  }
  if (deep) bad("The file ends in the middle of a document.");
  if (list && !ended) bad("The file ends before the list does.");
}
/** A whole number, as a number or as text, and nothing that JavaScript would only take for one. */
const whole = v => { if (typeof v !== "number" && typeof v !== "bigint" && !(v instanceof Double) && !/^[+-]?\d+$/.test(typeof v === "string" ? v : "")) throw Error(`${typeof v === "string" ? `"${v}"` : show(v)} is not a whole number`); return v };
/** A text as it stands in the bytes of a value: its length, itself and a zero. */
const textBytes = s => { if (typeof s !== "string") throw Error("A text is missing"); const b = utf8.encode(s); return joined(words32(b.length + 1), b, [0]) };
/** A value as Extended JSON writes the types that JSON hasn't. */
function typed(v) {
  if (Array.isArray(v)) return v.map(typed);
  if (!(v instanceof Map)) return v;
  const [key] = v.keys(), x = v.get(key);
  if (v.size === 1) switch (key) {
    case "$oid": return CALLS.ObjectId(x);
    case "$uuid": return CALLS.UUID(x);
    case "$numberInt": return CALLS.Int32(whole(x));
    case "$numberLong": return CALLS.Long(whole(x));
    case "$numberDouble":
      if (typeof x === "string" && !/^(NaN|[+-]?(Infinity|(\d+\.?\d*|\.\d+)(e[+-]?\d+)?))$/i.test(x)) throw Error(`"${x}" is not a number`);
      return CALLS.Double(typeof x === "boolean" ? "true" : x);
    case "$numberDecimal": return CALLS.Decimal128(x);
    case "$date": {
      if (typeof x === "string") return CALLS.ISODate(x);
      const ms = CALLS.Long(whole(x instanceof Map ? typed(x) : x)), far = ms > 8640000000000000n || ms < -8640000000000000n;
      return far ? new Raw(9, new Uint8Array(new BigInt64Array([ms]).buffer)) : new Date(Number(ms));
    }
    case "$undefined": return new Raw(6, new Uint8Array());
    case "$symbol": return new Raw(14, textBytes(x));
    case "$code": return new Raw(13, textBytes(x));
    case "$dbPointer": if (x instanceof Map) return new Raw(12, joined(textBytes(x.get("$ref")), unhex(typed(x.get("$id")).hex))); break;
    case "$minKey": return CALLS.MinKey();
    case "$maxKey": return CALLS.MaxKey();
    case "$binary": if (x instanceof Map) return CALLS.BinData(/^[0-9a-f]{1,2}$/i.test(x.get("subType")) ? parseInt(x.get("subType"), 16) : NaN, x.get("base64")); break;
    case "$regularExpression": if (x instanceof Map) return regex(x.get("pattern"), x.get("options")); break;
    case "$timestamp": if (x instanceof Map) return CALLS.Timestamp(x.get("t"), x.get("i")); break;
  }
  if (v.size === 2 && typeof v.get("$code") === "string" && v.get("$scope") instanceof Map) {
    const code = textBytes(v.get("$code")), scope = encode(typed(v.get("$scope")));
    return new Raw(15, joined(words32(4 + code.length + scope.length), code, scope));
  }
  return new Map([...v].map(([k, x]) => [k, typed(x)]));
}
async function* jsonDocs(file, read) {
  let n = 0;
  for await (const text of jsonTexts(file, read)) {
    n++;
    let d;
    try { d = typed(parse(text)) } catch (e) { throw Error(`Document ${num(n)} can't be read: ${e.message}`) }
    if (!(d instanceof Map)) throw Error(`Document ${num(n)} is no document.`);
    yield d;
  }
}
/** The rows of a CSV file. */
async function* csvRows(file, read, between) {
  let row = [], cell = "", quoted = false, closing = false, cr = false;
  const enclosed = () => { row.push(cell); cell = ""; const r = row; row = []; return r };
  for await (const text of textOf(file, read)) {
    for (let i = 0; i < text.length; i++) {
      const c = text[i];
      if (cr) { cr = false; if (c === "\n") continue }
      if (quoted) {
        if (c === '"') { quoted = false; closing = true } else cell += c;
      } else if (c === '"' && (closing || !cell)) { if (closing) cell += c; quoted = true; closing = false }
      else {
        closing = false;
        if (c === between) { row.push(cell); cell = "" }
        else if (c === "\n" || c === "\r") { cr = c === "\r"; const r = enclosed(); if (r.length > 1 || r[0]) yield r }
        else cell += c;
      }
      if (cell.length > LONGEST_TEXT) throw Error("A cell of this file is larger than the database takes. Is a quote missing?");
    }
  }
  if (quoted) throw Error("The file ends inside quotes.");
  if (cell || row.length) yield enclosed();
}
/** The sign between the cells: the one that the first line has most of. */
async function betweenIn(file) {
  const first = /^(?:"(?:[^"]|"")*"|[^\n\r"])*/.exec((await file.slice(0, 65536).text()).replace(/^\ufeff/, ""))[0].replace(/"(?:[^"]|"")*"/g, "");
  return [",", ";", "\t"].sort((a, b) => first.split(b).length - first.split(a).length)[0];
}
const AS = { auto: "Automatic", string: "Text", number: "Number", bool: "Boolean", date: "Date", id: "ObjectId", skip: "Leave out" };
const NUMBER = /^-?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?$/, DATE = /^\d{4}-\d\d-\d\d([T ]\d\d:\d\d(:\d\d(\.\d+)?)?(Z|[+-]\d\d:?\d\d)?)?$/;
const numberOf = s => {
  const m = NUMBER.exec(s);
  if (!m) return;
  if (m[2] || m[3]) return double(+s);
  const n = BigInt(s);
  return BigInt.asIntN(32, n) === n ? Number(n) : BigInt.asIntN(64, n) === n ? n : undefined;
};
/** What a cell means. Automatic leaves whatever it isn't sure of as text, such as 007 or a number too long to keep. */
function valueOf(s, as, name) {
  const was = asItWas(s);
  if (was !== s && as === "auto") return was;
  s = was;
  if (as === "string") return s;
  if (as === "number") { const n = numberOf(s.trim()) ?? (s.trim() && !isNaN(s) ? double(+s) : undefined); if (n === undefined) throw Error(`${s} is no number`); return n }
  if (as === "bool") { if (!/^(true|false)$/i.test(s.trim())) throw Error(`${s} is neither true nor false`); return /true/i.test(s) }
  if (as === "date") return CALLS.ISODate(s.trim());
  if (as === "id") return CALLS.ObjectId(s.trim());
  if (/^(true|false)$/.test(s)) return s === "true";
  if (name === "_id" && /^[0-9a-f]{24}$/.test(s)) return new Id(s);
  const n = numberOf(s);
  if (n !== undefined) return n;
  if (DATE.test(s)) { try { return CALLS.ISODate(s) } catch { return s } }
  if (/^[[{]/.test(s) || /^[A-Z]\w+\(.*\)$/.test(s)) { try { return typed(parse(s)) } catch { } }
  return s;
}
/** `as`: how each column is read, by its name. A name with dots, as address.city, is a field inside another. */
async function* csvDocs(file, read, between, as) {
  let names, paths, n = 0;
  for await (const row of csvRows(file, read, between)) {
    if (!names) {
      names = row.map(asItWas);
      paths = names.map(k => k.split("."));
      if (names.some(k => !k)) throw Error("The first line has to name every column, and one name is empty.");
      const inner = new Set(names.flatMap(k => k.split(".").slice(1).map((_, i, all) => k.split(".").slice(0, i + 1).join("."))));
      const twice = names.find((k, i) => names.indexOf(k) !== i || inner.has(k));
      if (twice) throw Error(`The first line has the column ${twice} twice.`);
      continue;
    }
    n++;
    if (row.length > names.length) throw Error(`Row ${num(n)} has ${many(row.length, "cell")}, and the first line names ${num(names.length)}.`);
    const d = new Map();
    for (let i = 0; i < row.length; i++) {
      const how = as?.[names[i]] || "auto";
      if (how === "skip" || row[i] === "") continue;
      let v;
      try { v = valueOf(row[i], how, names[i]) } catch (e) { throw Error(`Row ${num(n)}, column ${names[i]}: ${e.message.replace(/\.$/, "")}.`) }
      let on = d;
      for (const k of paths[i].slice(0, -1)) { if (!on.has(k)) on.set(k, new Map()); on = on.get(k) }
      on.set(paths[i].at(-1), v);
    }
    yield d;
  }
  if (!names) throw Error("This file is empty.");
}

// ---- import ----
/** Reads the start of the file, for the dialog. */
async function firstOf(F) {
  F.between = F.csv ? await betweenIn(F.file) : null;
  const first = [];
  for await (const d of F.csv ? csvDocs(F.file, { bytes: 0 }, F.between, F.as) : jsonDocs(F.file, { bytes: 0 })) { first.push(d); if (first.length === 3) break }
  if (!first.length) throw Error("There is no document in this file.");
  return first;
}
const preview = first => `<h3>The first ${first.length === 1 ? "document" : `${first.length} documents`}</h3><pre class="t-preview">${paint(plain(first.map(d => show(d, true)).join("\n").slice(0, 3000)))}</pre>`;
/** The columns of a CSV file, each with how it is read. */
async function columns(F) {
  let names, sample;
  for await (const row of csvRows(F.file, { bytes: 0 }, F.between)) { if (!names) names = row.map(asItWas); else { sample = row; break } }
  return `<div class="t-columns"><div aria-hidden="true"><span>Column</span><span>First value</span><span>Read as</span></div>${names.map((k, i) => `<label><span class="cut" title="${esc(k)}">${esc(plain(k))}</span><span class="help cut">${esc(plain((sample?.[i] || "").slice(0, 60)))}</span><select data-column="${i}" aria-label="Read ${esc(plain(k))} as">${Object.entries(AS).map(([v, t]) => `<option value="${v}">${t}</option>`).join("")}</select></label>`).join("")}</div>`;
}
/** Reads the whole file and, with `write`, puts its documents into the collection. */
async function pass(F, box, stop, write) {
  const read = { bytes: 0 }, done = { n: 0, added: 0, refused: 0, errors: [] };
  let batch = [], bytes = 0, last = 0;
  const send = async () => {
    if (!batch.length) return;
    const r = answered(await api("command", { insert: F.coll, documents: batch, ordered: F.ordered, $db: F.db }));
    done.added += Number(r.n);
    for (const e of r.writeErrors || []) { done.refused++; if (done.errors.length < 5) done.errors.push(`Document ${num(done.n - batch.length + Number(e.index) + 1)}: ${e.errmsg}`) }
    if (r.writeConcernError) throw Error(r.writeConcernError.errmsg);
    batch = []; bytes = 0;
  };
  try {
    for await (let d of F.csv ? csvDocs(F.file, read, F.between, F.as) : jsonDocs(F.file, read)) {
      if (stop.now || F.ordered && done.refused) break;
      done.n++;
      if (write) {
        if (!d.has("_id")) d = new Map([["_id", newId()], ...d]);
        const length = encode(d).length;
        if (batch.length && bytes + length > BYTES_AT_ONCE) { done.n--; await send(); done.n++; if (F.ordered && done.refused) break }
        batch.push(d); bytes += length;
        if (batch.length >= MOST_AT_ONCE) await send();
      }
      if (performance.now() - last > 100) {
        last = performance.now();
        tell(box, write ? `${many(done.added, "document")} added.` : `Checking the file: ${many(done.n, "document")} so far.`, F.file.size ? read.bytes / F.file.size : null);
        await new Promise(r => setTimeout(r)); // so that the page can draw, and hear the button that stops
      }
    }
    if (write && !stop.now && !(F.ordered && done.refused)) await send();
  } catch (e) {
    if (done.added) e.message = `${e.message} ${many(done.added, "document")} had been added before this.`;
    throw e;
  }
  return done;
}
async function run(F, after) {
  const form = $("form", dlg), box = document.createElement("div"), stop = { now: false }, halt = () => stop.now = true;
  box.innerHTML = progress("Checking the file."); $(".ask-body", form).prepend(box);
  const at = box.firstChild, fields = $$(".ask-body input, .ask-body select", form);
  fields.forEach(f => f.disabled = true);
  dlg.addEventListener("close", halt, { once: true });
  const leaving = e => e.preventDefault();
  addEventListener("beforeunload", leaving);
  try {
    // the whole file is read first, so that one which is broken further down changes nothing
    const all = await pass(F, at, stop, false);
    if (stop.now) return say("Import stopped. Nothing was added.");
    let done;
    try { done = await pass(F, at, stop, true) } finally { await after() } // what was added shows, also after a failure
    const added = `${many(done.added, "document")} ${done.added === 1 ? "was" : "were"} added to ${esc(plain(`${F.db}.${F.coll}`))}.`;
    if (done.refused) return ask("Not every document was added", `<p>${added} The server refused ${F.ordered ? "one, and the import stopped there" : num(done.refused)}${F.ordered ? "" : ", and nothing that was there has changed"}.</p><ul class="t-errors">${done.errors.map(e => `<li>${esc(plain(e.slice(0, 300)))}</li>`).join("")}</ul>${done.refused > done.errors.length ? `<p class="help">and ${num(done.refused - done.errors.length)} more</p>` : ""}`, "Close", () => {});
    say(stop.now ? `Import stopped. ${many(done.added, "document")} of ${num(all.n)} had been added.` : `${many(done.added, "document")} imported.`);
  } catch (e) {
    if (form.isConnected) throw e;
    say(e.message); // the dialog was closed meanwhile
  } finally {
    removeEventListener("beforeunload", leaving);
    dlg.removeEventListener("close", halt);
    box.remove(); fields.forEach(f => f.disabled = false);
  }
}
async function choose(file, after, at) {
  const [db, coll] = at ? refs(at) : [S.db, S.coll], F = { file, db, coll, csv: /\.(csv|tsv)$/i.test(file.name), as: {}, between: null, ordered: false };
  let body, wrong = "";
  try {
    if (!F.csv && !/\.(json|jsonl|ndjson)$/i.test(file.name)) F.csv = !/^\s*[[{]/.test((await file.slice(0, 4096).text()).replace(/^\ufeff/, ""));
    const first = await firstOf(F);
    body = `<div class="${F.csv ? "t-two" : ""}">${F.csv ? `<div class="t-part"><h3>Columns</h3>${await columns(F)}<p class="help">An empty cell leaves its field out.</p></div>` : ""}<div class="t-part" id="t-first">${preview(first)}</div></div><label class="check"><input type="checkbox" name="ordered"><span>Stop at the first document that the server refuses<span class="help">Otherwise the others are still added. A document whose _id is there already is refused, never replaced.</span></span></label>`;
  } catch (e) { wrong = e.message }
  if (!at && (S.db !== F.db || S.coll !== F.coll)) return;
  const title = `Import into ${esc(plain(`${F.db}.${F.coll}`))}`, help = `${esc(plain(file.name))}, ${size(file.size)}`;
  if (wrong) return ask(title, `${alert(esc(plain(wrong)))}<p class="help">A JSON file holds a list of documents, or one document on each line. A CSV file names the fields in its first line. Nothing was added.</p>`, "Choose another file", () => { dlg.close(); importDocs(after, at) }, "main", { help });
  ask(title, body, "Import", f => { F.ordered = f.has("ordered"); return run(F, after) }, "main", { help });
  $(".t-columns", dlg)?.addEventListener("change", async e => {
    F.as = Object.fromEntries($$(".t-columns label", dlg).map(l => [$("span", l).title, $("select", l).value]));
    const err = $(".err", dlg);
    try { const first = await firstOf(F); $("#t-first", dlg).innerHTML = preview(first); err.hidden = true } catch (x) { err.textContent = x.message; err.hidden = false }
  });
}
/** Asks for a file and imports it into the collection `at`, or the one that is shown. `after` draws the page anew. */
importDocs = (after, at) => {
  const i = document.createElement("input");
  i.type = "file"; i.accept = ".json,.jsonl,.ndjson,.csv,.tsv,application/json,text/csv";
  i.onchange = () => i.files[0] && choose(i.files[0], after, at).catch(e => say(e.message));
  i.click();
};
}

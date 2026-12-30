// The search language, turned into a filter:
//   word  "a phrase"  -not  /regex/i  a OR b  ( … )  from: to: subject: filename: label: is:unread has:attachment larger:5M before:2026-03-01 header:x-list=news id:…
// With { text: true } words go to the text index, which a filter can use only once and not everywhere; the rest becomes regular expressions.
const esc = (s) => s.replace(/[.*+?^${}()|[\]\\/]/g, "\\$&"), size = (s) => { const m = /^([\d.]+)([kmg]?)b?$/i.exec(s); if (!m) throw new Error(`not a size: ${s}`); return Math.round(+m[1] * { "": 1, k: 1e3, m: 1e6, g: 1e9 }[m[2].toLowerCase()]); };
export function tokens(text) {
  const out = []; let i = 0;
  while (i < text.length) {
    const c = text[i]; if (/\s/.test(c)) { i++; continue; } if (c === "(" || c === ")") { out.push({ t: c }); i++; continue; }
    let not = false; if (c === "-" && i + 1 < text.length && !/\s/.test(text[i + 1])) { not = true; i++; }
    if (text[i] === "(") { out.push({ t: "(", not }); i++; continue; }
    let key; const k = /^([a-z]+):/i.exec(text.slice(i)); if (k) { key = k[1].toLowerCase(); i += k[0].length; }
    const quote = text[i] === '"' ? '"' : text[i] === "/" ? "/" : null; let v = "", flags = "";
    if (quote) { i++; while (i < text.length && text[i] !== quote) { if (quote === "/" && text[i] === "\\" && text[i + 1] === "/") i++; else if (quote === "/" && text[i] === "\\") v += text[i++]; v += text[i++] ?? ""; } i++; if (quote === "/") while (/[imsx]/.test(text[i] ?? "")) flags += text[i++]; }
    else while (i < text.length && !/[\s()]/.test(text[i])) v += text[i++];
    if (!key && !quote && !not && v === "OR") out.push({ t: "OR" }); else out.push({ t: "term", not, key, v, quote, flags });
  }
  return out;
}
export function parse(text) {
  const t = tokens(text); let p = 0;
  const any = () => { const l = [all()]; while (t[p]?.t === "OR") { p++; l.push(all()); } return l.length > 1 ? { or: l } : l[0]; };
  const all = () => { const l = []; while (p < t.length && t[p].t !== ")" && t[p].t !== "OR") { const x = t[p++]; if (x.t === "(") { const e = any(); if (t[p]?.t === ")") p++; l.push(x.not ? { not: e } : e); } else l.push(x); } return { and: l }; };
  const l = []; while (p < t.length) { l.push(any()); if (t[p]?.t === ")") p++; } return l.length === 1 ? l[0] : { and: l };
}
const rx = (x, whole) => (x.quote === "/" ? { $regex: x.v, $options: x.flags } : { $regex: whole ? `(?<!\\w)${esc(x.v)}(?!\\w)` : esc(x.v).replace(/\\\*/g, ".*"), $options: "i" });
function term(x) {
  const v = x.v, l = v.toLowerCase();
  switch (x.key) {
    case "from": return /^[^@\s]+@[^@\s]+$/.test(v) && !x.quote ? { "from.addr": l } : { $or: [{ "from.addr": rx(x) }, { "from.name": rx(x) }] };
    case "to": return /^[^@\s]+@[^@\s]+$/.test(v) && !x.quote ? { $or: [{ "to.addr": l }, { "cc.addr": l }] } : { to: { $elemMatch: { $or: [{ addr: rx(x) }, { name: rx(x) }] } } };
    case "subject": return { subject: rx(x) };
    case "filename": return { "attachments.name": x.quote === "/" ? rx(x) : { $regex: `^${esc(l).replace(/\\\*/g, ".*")}$`, $options: "i" } };
    case "label": case "in": return { labels: l };
    case "is": return { unread: { "flags.read": false }, read: { "flags.read": true }, starred: { "flags.starred": true }, held: { held: true }, snoozed: { snoozeUntil: { $exists: true } } }[l] ?? { labels: l };
    case "has": return l === "attachment" ? { "attachments.0": { $exists: true } } : { attachments: { $elemMatch: { type: { $regex: `^${esc(l)}/` } } } };
    case "larger": return { size: { $gte: size(v) } };
    case "smaller": return { size: { $lt: size(v) } };
    case "before": return { at: { $lt: new Date(v) } };
    case "after": return { at: { $gte: new Date(v) } };
    case "header": { const [k, ...r] = v.split("="); return { [`headers.${k.toLowerCase()}`]: r.length ? r.join("=") : { $exists: true } }; }
    case "id": return { mid: v };
    default: { const r = rx(x.key ? { ...x, v: `${x.key}:${v}` } : x, true); return { $or: [{ subject: r }, { body: r }] }; }
  }
}
export function compile(text, { text: useText = true } = {}) {
  let tree = parse(text), words = null;
  const plain = (x) => x.t === "term" && !x.key && x.quote !== "/";
  if (useText && tree.and && tree.and.some((x) => plain(x) && !x.not)) {
    words = tree.and.filter(plain).map((x) => (x.not ? "-" : "") + (x.quote ? `"${x.v}"` : x.v)).join(" "); tree = { and: tree.and.filter((x) => !plain(x)) };
  }
  const walk = (n) => { if (n.t === "term") return n.not ? { $nor: [term(n)] } : term(n); if (n.or) return build2(n, "or"); if (n.and) return build2(n, "and"); return { $nor: [some(walk(n.not))] }; };
  const some = (x) => (Object.keys(x).length ? x : { _id: { $exists: true } });
  const build2 = (n, k) => { const l = n[k].map(walk); if (k === "or") return { $or: l.map(some) }; const f = l.filter((x) => Object.keys(x).length); return f.length > 1 ? { $and: f } : f[0] ?? {}; };
  const rest = walk(tree);
  return { words, filter: words ? { $text: { $search: words }, ...rest } : rest };
}

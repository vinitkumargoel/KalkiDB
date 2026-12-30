// Made-up people and mail. Every address ends in .example, .test or .invalid, which no real mail reaches, and nothing is sent.
import { rng, oid, Long, Decimal128 } from "./lib.mjs";
import { plainSubject, DAY } from "./app.mjs";
export const T0 = Date.UTC(2026, 0, 5, 8);
const FIRST = ["Ann", "Bob", "Zoë", "José", "İpek", "Straße", "Mei 美", "Олег", "Nour", "O'Neil", "Anne-Marie", "van der Berg"], HOSTS = ["acme.example", "mail.test", "lists.example", "shop.invalid", "ACME.example".toLowerCase()];
export const PEOPLE = Array.from({ length: 60 }, (_, i) => ({ name: `${FIRST[i % FIRST.length]}${i >= FIRST.length ? " " + String.fromCharCode(65 + (i % 26)) : ""}`, addr: `p${i}@${HOSTS[i % HOSTS.length]}` }));
export const WORDS = "budget invoice plan meeting running runs ran quarterly report contract café naïve résumé Straße STRASSE ticket flight hotel payment overdue reminder draft final the and not you your don't re-send e-mail v2.0 C++ $100 50% déjà über größe факт Факты meetings planned planning invoices agree agreed agreement team teams ﬁnal İstanbul istanbul 😀 100€ user@host.example http://a.example/x?y=1".split(" ");
export const LANGS = ["english", "german", "french", "russian", "none", "spanish"], LABELS = ["work", "family", "receipts", "travel", "lists", "todo", "projects/kalki", "projects/büro", "2026"];
const FILES = ["report.pdf", "Report-final.PDF", "photo.jpeg", "budget 2026.xlsx", "notes.txt", "archive.tar.gz", "Vertrag_größe.docx", "invoice-[12].pdf", "a+b.txt"], TYPES = ["application/pdf", "image/jpeg", "text/plain", "application/zip"];
export const sentence = (r, n) => Array.from({ length: n }, () => r.pick(WORDS)).join(r.maybe(0.1) ? "\n" : " ");
export function mail(r, n, { reply, box = "" } = {}) {
  const from = PEOPLE[r.zipf(PEOPLE.length)], files = r.maybe(0.25) ? Array.from({ length: 1 + r.int(3) }, () => { const b = r.zipf(400); return { name: r.pick(FILES), type: r.pick(TYPES), size: 1000 + b * 7919, blob: b }; }) : [];
  const m = { _id: oid(5, n), mid: `<${n}.${box}@mail.test>`, from, to: r.some(PEOPLE, 1 + r.int(3)), subject: reply ? `${r.pick(["Re: ", "RE: ", "Fwd: ", "AW: Re: ", "re[2]: "])}${reply.subject.replace(/^((re|fwd|aw)(\[\d\])?: )+/i, "")}` : sentence(r, 1 + r.int(5)), body: r.maybe(0.03) ? "" : sentence(r, 3 + r.int(40)), size: 0 };
  if (r.maybe(0.2)) m.cc = r.some(PEOPLE, 1 + r.int(2)); if (r.maybe(0.5)) m.lang = r.pick(LANGS); if (files.length) m.attachments = files;
  if (r.maybe(0.3)) m.headers = { "x-list": r.pick(["news", "dev", "ops"]), "x-prio": r.pick([1, 3, "3", Long.fromNumber(5), Decimal128.fromString("1.0"), null]), ...(r.maybe(0.3) ? { received: [{ by: "mx1.test", hop: 1 }, { by: r.pick(["mx2.test", "mx3.test"]), hop: 2 }] } : {}) };
  if (reply) { m.inReplyTo = reply.mid; if (r.maybe(0.7)) m.references = [...(reply.references ?? []).slice(-4), reply.mid].slice(0, r.maybe(0.8) ? 9 : 1); }
  m.size = 200 + Buffer.byteLength(m.body) + files.reduce((a, f) => a + f.size, 0); return m;
}
// a mailbox filled directly, not by deliver(): for large ones
export function* bulk(seed, box, count, { from = 0, span = 700 * DAY } = {}) {
  const r = rng(seed), recent = [];
  for (let i = 0; i < count; i++) {
    const n = from + i, reply = recent.length && r.maybe(0.45) ? r.pick(recent) : null, { references, inReplyTo, ...m } = mail(r, n, { reply, box });
    const doc = { ...m, ...(reply ? { refs: [...(references ?? []), inReplyTo] } : {}), box, uid: i + 1, modseq: 1 + Math.floor(i / 50), thread: reply ? reply.thread : m._id, at: new Date(T0 - span + Math.floor((i * span) / count)), subjectKey: plainSubject(m.subject),
      labels: [r.pick(["inbox", "inbox", "archive", "archive", "archive", "sent", "spam", "trash"]), ...r.some(LABELS, r.zipf(4))].sort(), flags: { read: r.maybe(0.93), starred: r.maybe(0.02) }, held: r.maybe(0.01) };
    if (r.maybe(0.002)) doc.snoozeUntil = new Date(+doc.at + 9 * DAY); recent.push({ ...m, references, thread: doc.thread }); if (recent.length > 40) recent.shift(); yield doc;
  }
}
export const threadsOf = (box) => [{ $match: { box } }, { $sort: { box: 1, thread: 1, at: 1 } }, { $group: { _id: "$thread", box: { $first: "$box" }, subject: { $first: "$subject" }, count: { $sum: 1 }, unread: { $sum: { $cond: ["$flags.read", 0, 1] } }, firstAt: { $min: "$at" }, lastAt: { $max: "$at" }, size: { $sum: "$size" }, sets: { $push: "$labels" }, mids: { $push: "$mid" } } }, { $set: { labels: { $reduce: { input: "$sets", initialValue: [], in: { $setUnion: ["$$value", "$$this"] } } } } }, { $unset: "sets" }, { $merge: { into: "threads", whenMatched: "replace" } }];
// a random search in the app's language
export function query(r, depth = 0) {
  const word = () => r.pick(WORDS).replace(/["()]/g, ""), who = () => r.pick(PEOPLE);
  const t = () => r.pick([word, word, word, () => `"${word()} ${word()}"`, () => "-" + word(), () => `-"${word()} ${word()}"`, () => `from:${r.pick(["ann", "zoë", "O'Neil", who().addr, "acme", "İpek"])}`, () => `to:${r.pick([who().addr, "bob", "mail.test"])}`, () => `subject:${word()}`, () => `subject:"${word()} ${word()}"`, () => `filename:${r.pick(["*.pdf", "report*", "invoice-[12].pdf", "a+b.txt", "*größe*"])}`,
    () => `label:${r.pick([...LABELS, "inbox"])}`, () => `is:${r.pick(["unread", "read", "starred", "held", "snoozed"])}`, () => r.pick(["has:attachment", "has:image", "-has:attachment"]), () => `larger:${r.pick(["5k", "0.5M", "2M"])}`, () => `smaller:${r.pick(["1k", "400"])}`, () => `before:2026-0${1 + r.int(4)}-1${r.int(10)}`, () => `after:2025-1${r.int(3)}-0${1 + r.int(9)}`, () => `header:${r.pick(["x-list=news", "x-list", "x-prio=3", "-none"])}`,
    () => `/${r.pick(["inv\\w+s?", "^re", "(\\w+) \\1", "\\bplan(?!n)", "[а-я]+ты", "caf[eé]", "\\d+[%€]", "(?<=don)'t", "final$", "stra(ss|ß)e", "\\p{Lu}{3,}", "^$", "."])}/${r.pick(["", "i", "m", "is", "x"])}`])();
  const l = Array.from({ length: 1 + r.int(4) }, () => (depth < 2 && r.maybe(0.15) ? `${r.maybe(0.3) ? "-" : ""}(${query(r, depth + 1)})` : t())); return l.join(r.maybe(0.2) ? " OR " : " ");
}

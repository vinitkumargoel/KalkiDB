#!/usr/bin/env node
// Writes src/types/unicode.bin, the character data of regular expressions:
//   npm pack @unicode/unicode-14.0.0 && tar xzf unicode-*.tgz && node tools/unicode.mjs package src/types/unicode.bin
// Unicode 14 is what the PCRE2 in MongoDB 9.0 has. The layout, which src/types/unicode.rs reads:
//   four u32: where each part ends. All numbers are varints: 7 bits a byte, low bits first, high bit = more.
//   1. general categories: runs (length << 5 | category), category 29 being Cn
//   2. sets, each: byte length, number of bases, the bases' ids, then the distances between the points where membership
//      flips. A set is that XOR its bases. Ids: 0..30 categories, 30..38 their unions, then as listed here.
//   3. names: one line per kind (union, script, property, bidi), entries separated by ';', other names of one by ','
//   4. case: runs of characters with the same distance to their folded form: gap, count << 1 | (step - 1), zigzag distance
import fs from 'node:fs';
import path from 'node:path';
const [, , root, out] = process.argv;
const load = async f => (await import(path.resolve(root, f))).default;
const flips = async f => [...(await load(f + '/ranges.mjs'))].flatMap(r => [r.begin, r.end]);
const xor = (a, b) => {
  const o = [];
  for (let i = 0, j = 0; i < a.length || j < b.length;) {
    if (i < a.length && j < b.length && a[i] === b[j]) i++, j++;
    else o.push(j >= b.length || i < a.length && a[i] < b[j] ? a[i++] : b[j++]);
  }
  return o;
};
const has = (s, c) => { let n = 0; while (n < s.length && s[n] <= c) n++; return n & 1; };
const union = (a, b) => {
  const cut = [...new Set([...a, ...b])].sort((x, y) => x - y);
  let on = 0; const o = [];
  for (const c of cut) { const h = has(a, c) | has(b, c); if (h !== on) o.push(c), on = h; }
  return o;
};
const varint = n => { const o = []; while (n > 127) o.push(n & 127 | 128), n = Math.floor(n / 128); return [...o, n]; };
const deltas = s => s.flatMap((c, i) => varint(c - (i ? s[i - 1] : 0)));

const GC = 'Control Format Private_Use Surrogate Lowercase_Letter Modifier_Letter Other_Letter Titlecase_Letter Uppercase_Letter Spacing_Mark Enclosing_Mark Nonspacing_Mark Decimal_Number Letter_Number Other_Number Connector_Punctuation Dash_Punctuation Close_Punctuation Final_Punctuation Initial_Punctuation Other_Punctuation Open_Punctuation Currency_Symbol Modifier_Symbol Math_Symbol Other_Symbol Line_Separator Paragraph_Separator Space_Separator Unassigned'.split(' ');
const GCN = 'cc;cf;co;cs;ll;lm;lo;lt;lu;mc;me;mn;nd;nl;no;pc;pd;pe;pf;pi;po;ps;sc;sk;sm;so;zl;zp;zs;cn;c;l;m;n;p;s;z;lc,l&';
const UNIONS = [[0, 1, 2, 3, 29], [4, 5, 6, 7, 8], [9, 10, 11], [12, 13, 14], [15, 16, 17, 18, 19, 20, 21], [22, 23, 24, 25], [26, 27, 28], [4, 7, 8]];
// ISO 15924 codes, in the order of the scripts' names
const CODES = 'adlm ahom hluw arab armn avst bali bamu bass batk beng bhks bopo brah brai bugi buhd cans cari aghb cakm cham cher chrs zyyy copt,qaac xsux cprt cpmn cyrl dsrt deva diak dogr dupl egyp elba elym ethi geor glag goth gran grek gujr gong guru hani hang rohg hano hatr hebr hira armi zinh,qaai phli prti java kthi knda kana kali khar kits khmr khoj sind laoo latn lepc limb lina linb lisu lyci lydi mahj maka mlym mand mani marc gonm medf mtei mend merc mero plrd modi mong mroo mult mymr nbat nand talu newa nkoo nshu hmnp ogam olck hung ital narb perm xpeo sogo sarb orkh ougr orya osge osma hmng palm pauc phag phnx phlp rjng runr samr saur shrd shaw sidd sgnw sinh sogd sora soyo sund sylo syrc tglg tagb tale lana tavt takr taml tnsa tang telu thaa thai tibt tfng tirh toto ugar zzzz vaii vith wcho wara yezi yiii zanb'.split(' ');
const PROPS = 'Alphabetic alpha;Lowercase lower;Uppercase upper;ID_Start ids;XID_Start xids;ID_Continue idc;XID_Continue xidc;Cased -;Case_Ignorable ci;Changes_When_Casefolded cwcf;Changes_When_Casemapped cwcm;Changes_When_Lowercased cwl;Changes_When_Titlecased cwt;Changes_When_Uppercased cwu;Grapheme_Base grbase;Grapheme_Extend grext;Grapheme_Link grlink;ASCII -;ASCII_Hex_Digit ahex;Bidi_Control bidic;Bidi_Mirrored bidim;Dash -;Default_Ignorable_Code_Point di;Deprecated dep;Diacritic dia;Emoji -;Emoji_Component ecomp;Emoji_Modifier emod;Emoji_Modifier_Base ebase;Emoji_Presentation epres;Extended_Pictographic extpict;Extender ext;Hex_Digit hex;IDS_Binary_Operator idsb;IDS_Trinary_Operator idst;Ideographic ideo;Join_Control joinc;Logical_Order_Exception loe;Math -;Noncharacter_Code_Point nchar;Pattern_Syntax patsyn;Pattern_White_Space patws;Prepended_Concatenation_Mark pcm;Quotation_Mark qmark;Radical -;Regional_Indicator ri;Sentence_Terminal sterm;Soft_Dotted sd;Terminal_Punctuation term;Unified_Ideograph uideo;Variation_Selector vs;White_Space space,wspace'.split(';').map(x => x.split(' '));
const BIDI = 'Arabic_Letter al;Arabic_Number an;Paragraph_Separator b;Boundary_Neutral bn;Common_Separator cs;European_Number en;European_Separator es;European_Terminator et;First_Strong_Isolate fsi;Left_To_Right l;Left_To_Right_Embedding lre;Left_To_Right_Isolate lri;Left_To_Right_Override lro;Nonspacing_Mark nsm;Other_Neutral on;Pop_Directional_Format pdf;Pop_Directional_Isolate pdi;Right_To_Left r;Right_To_Left_Embedding rle;Right_To_Left_Isolate rli;Right_To_Left_Override rlo;Segment_Separator s;White_Space ws'.split(';').map(x => x.split(' '));
const low = s => s.toLowerCase().replaceAll('_', '');

const cats = [];
for (const c of GC) cats.push(await flips('General_Category/' + c));
const known = [...cats, ...UNIONS.map(u => u.map(i => cats[i]).reduce(xor))];
const sets = [];
const add = s => {
  let bases = [], rest = s;
  while (bases.length < 6) {
    let best = null;
    known.forEach((k, id) => {
      const d = xor(rest, k);
      if (deltas(d).length + 1 < (best ? best.size : deltas(rest).length)) best = { id, d, size: deltas(d).length + 1 };
    });
    if (!best) break;
    bases.push(best.id), rest = best.d;
  }
  known.push(s);
  const b = [bases.length, ...bases.flatMap(varint), ...deltas(rest)];
  sets.push(...varint(b.length), ...b);
};
const scripts = fs.readdirSync(path.join(root, 'Script')).filter(d => fs.existsSync(path.join(root, 'Script', d, 'ranges.mjs'))).sort();
if (scripts.length !== CODES.length) throw Error(scripts.length + ' scripts, ' + CODES.length + ' codes');
const sc = [];
for (const s of scripts) sc.push(await flips('Script/' + s));
sc.forEach(add);
// scripts with their extensions, which a plain script name means
for (const [i, s] of scripts.entries()) add(fs.existsSync(path.join(root, 'Script_Extensions', s, 'ranges.mjs')) ? union(sc[i], await flips('Script_Extensions/' + s)) : sc[i]);
for (const [p] of PROPS) add(p === 'Bidi_Mirrored' ? [...(await load('Bidi_Mirroring_Glyph/index.mjs')).keys()].sort((a, b) => a - b).map(c => [c, c + 1]).reduce(xor, []) : await flips('Binary_Property/' + p));
for (const [p] of BIDI) add(await flips('Bidi_Class/' + p));
for (const p of ['Control', 'Extend', 'Prepend', 'SpacingMark', 'L', 'V', 'T']) add(await flips('Grapheme_Cluster_Break/' + p));

const edges = cats.flatMap((s, i) => s.map((c, k) => [c, k % 2 ? -1 : i])).filter(e => e[1] >= 0).sort((a, b) => a[0] - b[0]);
const gc = edges.flatMap(([c, i], k) => varint(((k + 1 < edges.length ? edges[k + 1][0] : 0x110000) - c) * 32 + i));

const name = (n, x) => [...new Set([low(n), ...(x === '-' ? [] : x.split(','))])].join(',');
const names = [GCN, scripts.map((s, i) => name(s, CODES[i])).join(';'), PROPS.map(([n, x]) => name(n, x)).join(';'), BIDI.map(x => x[1]).join(';')].join('\n');

const fold = [...(await load('Case_Folding/C/code-points.mjs')), ...(await load('Case_Folding/S/code-points.mjs'))].map(([a, b]) => [a, b - a]).sort((a, b) => a[0] - b[0]);
const cases = [];
for (let i = 0, last = 0; i < fold.length;) {
  const [c, d] = fold[i];
  const step = i + 1 < fold.length && fold[i + 1][1] === d && fold[i + 1][0] - c <= 2 ? fold[i + 1][0] - c : 1;
  let n = 1;
  while (i + n < fold.length && fold[i + n][1] === d && fold[i + n][0] === c + n * step) n++;
  cases.push(...varint(c - last), ...varint(n * 2 + step - 1), ...varint(d < 0 ? -d * 2 - 1 : d * 2));
  last = c + (n - 1) * step, i += n;
}
const parts = [gc, sets, [...Buffer.from(names)], cases];
const head = Buffer.alloc(16);
parts.reduce((at, p, i) => (head.writeUInt32LE(at + p.length, i * 4), at + p.length), 16);
fs.writeFileSync(out, Buffer.concat([head, ...parts.map(p => Buffer.from(p))]));
console.log('categories, sets, names, case:', parts.map(p => p.length).join(' '), 'known sets', known.length, 'first script', 38, scripts.length, PROPS.length, BIDI.length);

"use strict";
// Two-step sign-in: turning it on and off, the spare codes, and the square that a phone reads. The sign-in itself is in access.js.

const { qrCode, twoStepOff } = (() => {
// ---- a QR code: bytes, error correction L, versions 1 to 10, which holds far more than an address for a phone ----
/** For each version: bytes of data, bytes of correction in a block, blocks. */
const QR_VERSIONS = [[19, 7, 1], [34, 10, 1], [55, 15, 1], [80, 20, 1], [108, 26, 1], [136, 18, 2], [156, 20, 2], [194, 24, 2], [232, 30, 2], [274, 18, 4]];
const QR_ALIGN = [[], [6, 18], [6, 22], [6, 26], [6, 30], [6, 34], [6, 22, 38], [6, 24, 42], [6, 26, 46], [6, 28, 50]];
/** Multiplying in the field that the correction is reckoned in. */
const times = (x, y) => { let z = 0; for (let i = 7; i >= 0; i--) { z = z << 1 ^ (z >> 7) * 0x11d; z ^= (y >> i & 1) * x } return z };
function correction(data, n) {
  let divisor = Array(n).fill(0), root = 1;
  divisor[n - 1] = 1;
  for (let i = 0; i < n; i++) { for (let j = 0; j < n; j++) { divisor[j] = times(divisor[j], root); if (j + 1 < n) divisor[j] ^= divisor[j + 1] } root = times(root, 2) }
  const rest = Array(n).fill(0);
  for (const b of data) { const f = b ^ rest.shift(); rest.push(0); divisor.forEach((d, i) => rest[i] ^= times(d, f)) }
  return rest;
}
/** The squares, as rows of true for a dark one. */
function qrCode(text) {
  const bytes = new TextEncoder().encode(text);
  const v = QR_VERSIONS.findIndex(([size], i) => bytes.length + (i < 9 ? 2 : 3) <= size) + 1;
  if (!v) return null;
  const [room, extra, count] = QR_VERSIONS[v - 1], bits = [];
  const put = (value, n) => { for (let i = n - 1; i >= 0; i--) bits.push(value >> i & 1) };
  put(4, 4); put(bytes.length, v < 10 ? 8 : 16); bytes.forEach(b => put(b, 8));
  put(0, Math.min(4, room * 8 - bits.length)); put(0, (8 - bits.length % 8) % 8);
  for (let pad = 0xec; bits.length < room * 8; pad ^= 0xfd) put(pad, 8);
  const data = Array.from({ length: room }, (_, i) => bits.slice(i * 8, i * 8 + 8).reduce((n, b) => n << 1 | b, 0));
  // the blocks, the last ones a byte longer if it doesn't divide, then taken byte by byte from each in turn
  const blocks = [], short = Math.floor(room / count), long = room % count;
  for (let i = 0, at = 0; i < count; i++) { const len = short + (i >= count - long ? 1 : 0); blocks.push(data.slice(at, at += len)) }
  const all = [], checks = blocks.map(b => correction(b, extra));
  for (let i = 0; i <= short; i++) blocks.forEach(b => i < b.length && all.push(b[i]));
  for (let i = 0; i < extra; i++) checks.forEach(c => all.push(c[i]));

  const n = 17 + 4 * v, dark = Array.from({ length: n }, () => Array(n).fill(false)), taken = dark.map(r => [...r]);
  const set = (x, y, d) => { dark[y][x] = d; taken[y][x] = true };
  for (let i = 0; i < n; i++) { set(6, i, i % 2 === 0); set(i, 6, i % 2 === 0) }
  for (const [cx, cy] of [[3, 3], [n - 4, 3], [3, n - 4]]) for (let dy = -4; dy <= 4; dy++) for (let dx = -4; dx <= 4; dx++) {
    const x = cx + dx, y = cy + dy, far = Math.max(Math.abs(dx), Math.abs(dy));
    if (x >= 0 && x < n && y >= 0 && y < n) set(x, y, far !== 2 && far !== 4);
  }
  const marks = QR_ALIGN[v - 1], last = marks.length - 1;
  marks.forEach((cx, i) => marks.forEach((cy, j) => {
    if (!i && !j || !i && j === last || i === last && !j) return;
    for (let dy = -2; dy <= 2; dy++) for (let dx = -2; dx <= 2; dx++) set(cx + dx, cy + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
  }));
  // what the code says of itself: level L and the first mask
  let rest = 0b01000;
  for (let i = 0; i < 10; i++) rest = rest << 1 ^ (rest >> 9) * 0x537;
  const format = (0b01000 << 10 | rest) ^ 0x5412, bit = i => (format >> i & 1) === 1;
  for (let i = 0; i <= 5; i++) set(8, i, bit(i));
  set(8, 7, bit(6)); set(8, 8, bit(7)); set(7, 8, bit(8));
  for (let i = 9; i < 15; i++) set(14 - i, 8, bit(i));
  for (let i = 0; i < 8; i++) set(n - 1 - i, 8, bit(i));
  for (let i = 8; i < 15; i++) set(8, n - 15 + i, bit(i));
  set(8, n - 8, true);
  if (v >= 7) {
    let r = v;
    for (let i = 0; i < 12; i++) r = r << 1 ^ (r >> 11) * 0x1f25;
    const word = v << 12 | r;
    for (let i = 0; i < 18; i++) { const d = (word >> i & 1) === 1, a = n - 11 + i % 3, b = Math.floor(i / 3); set(a, b, d); set(b, a, d) }
  }
  // the data goes up and down in columns of two, from the right, around what is taken
  let i = 0;
  for (let right = n - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5;
    for (let step = 0; step < n; step++) for (let j = 0; j < 2; j++) {
      const x = right - j, y = (right + 1 & 2) === 0 ? n - 1 - step : step;
      if (taken[y][x]) continue;
      dark[y][x] = (i < all.length * 8 && (all[i >> 3] >> (7 - (i & 7)) & 1) === 1) !== ((x + y) % 2 === 0);
      i++;
    }
  }
  return dark;
}
const qrPicture = text => {
  const rows = qrCode(text);
  if (!rows) return "";
  const n = rows.length + 8;
  return `<svg class="t-qr" viewBox="0 0 ${n} ${n}" role="img" aria-label="QR code for your authenticator app" shape-rendering="crispEdges"><rect width="${n}" height="${n}"/><path d="${rows.map((r, y) => r.map((d, x) => d ? `M${x + 4} ${y + 4}h1v1h-1z` : "").join("")).join("")}"/></svg>`;
};

// ---- turning it on and off ----
const askTwoStep = (what, more = {}) => own("twostep", { do: what, ...more });
const passwordInput = `<label>Password<input name="pwd" type="password" autocomplete="current-password" required></label>`;
const codeInput = (help = "The six digits that your app shows now.") => `<label>Code<input name="code" inputmode="numeric" autocomplete="one-time-code" spellcheck="false" required><span class="help">${help}</span></label>`;
/** The spare codes, which are shown this once. */
function showSpare(codes, title) {
  const text = codes.join("\n");
  ask(title, `<p>Keep these codes in a safe place. Each one lets you in once when you don't have your phone. You won't see them again.</p><pre class="t-codes">${esc(text)}</pre><div class="row">${btn("copy", "Copy codes", "small", text)}</div>`, "I have kept them", () => {});
  $(".end [data-act=cancel]", dlg).remove();
}
async function setUp() {
  ask("Turn on two-step sign-in", `<p>Signing in to this dashboard then takes your password and a code from an app on your phone, such as Google Authenticator or 1Password. Drivers and mongosh still sign in with the password alone.</p>${passwordInput}`, "Continue", async f => {
    const r = await askTwoStep("begin", { pwd: f.get("pwd") });
    ask("Add KalkiDB to your app", `<p>Scan this code with your authenticator app.</p>${qrPicture(r.uri)}<details><summary>Type the key instead</summary>${copy(r.secret.match(/.{1,4}/g).join(" "))}</details>${codeInput()}`, "Turn on", async f => {
      const done = await askTwoStep("on", { code: f.get("code") });
      showSpare(done.spare, "Two-step sign-in is on");
    });
  });
}
async function manage() {
  const s = await askTwoStep("status");
  if (!s.password) return ask("Two-step sign-in", "<p>You sign in through your provider, so turn two-step sign-in on there.</p>", "Close", () => {});
  if (!s.on) return setUp();
  ask("Two-step sign-in is on", `<p>${many(s.spare, "spare code")} left.</p><div class="row">${btn("twostepspare", "New spare codes", "small")}${btn("twostepstop", "Turn off", "small danger")}</div>`, "Close", () => {});
}
const proven = (what, title, yes, after, cls = "main") => ask(title, `${passwordInput}${codeInput("From your app, or one of your spare codes.")}`, yes, async f => after(await askTwoStep(what, { pwd: f.get("pwd"), code: f.get("code") })), cls);
/** For one who has lost their phone. */
const twoStepOff = (user, db, then) => sure(`Turn off two-step sign-in of ${esc(user)}?`, "They sign in with the password alone, until they turn it on again.", user, "Turn off", async () => { await askTwoStep("reset", { user, db }); await then(); say("Two-step sign-in is off.") });
Object.assign(ACT, {
  twostep: manage,
  twostepspare: () => proven("spare", "New spare codes", "Make new codes", r => showSpare(r.spare, "Your new spare codes")),
  twostepstop: () => proven("off", "Turn off two-step sign-in", "Turn off", () => say("Two-step sign-in is off."), "danger"),
});
return { qrCode, twoStepOff };
})();

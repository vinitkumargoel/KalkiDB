// The motion of the numbers. The HTML already has every final figure, so nothing here is needed to read the page.
const still = matchMedia("(prefers-reduced-motion: reduce)");
const fmt = (n) => n.toLocaleString("en-US", { maximumFractionDigits: 2 });
const names = { kalkidb: "KalkiDB", mongodb: "MongoDB", documentdb: "DocumentDB" };
const ease = (t) => 1 - (1 - t) ** 4;
const NS = "http://www.w3.org/2000/svg";

/** Calls step(0 to 1) for ms milliseconds, once at 1 if motion is off. Returns a function that stops it. */
function run(ms, step, done) {
  if (still.matches) { step(1); done?.(); return () => {}; }
  let id, from;
  const frame = (now) => {
    from ??= now;
    const t = Math.min(1, (now - from) / ms);
    step(t);
    if (t < 1) id = requestAnimationFrame(frame);
    else done?.();
  };
  id = requestAnimationFrame(frame);
  return () => cancelAnimationFrame(id);
}

/** Once, when a part of the element is on the screen. */
function whenSeen(element, action, threshold = 0.2) {
  const watch = new IntersectionObserver((entries) => {
    if (entries.some((e) => e.isIntersecting)) { watch.disconnect(); action(); }
  }, { threshold });
  watch.observe(element);
}

/** Hides what is still below the screen until it comes into view. What already shows stays as it is. */
function reveal(element, threshold) {
  if (still.matches || element.getBoundingClientRect().top < innerHeight) return;
  element.dataset.wait = "";
  whenSeen(element, () => { element.dataset.seen = ""; void element.offsetWidth; delete element.dataset.wait; }, threshold);
}

function canvasOf(canvas, height) {
  const box = canvas.getBoundingClientRect();
  const scale = Math.min(2, devicePixelRatio || 1);
  if (height) canvas.style.height = `${height}px`;
  const h = height ?? box.height;
  canvas.width = Math.round(box.width * scale);
  canvas.height = Math.round(h * scale);
  const ctx = canvas.getContext("2d");
  ctx.scale(scale, scale);
  return { ctx, w: box.width, h };
}

/** The colour that a class of numbers.css stands for, in the theme that shows now. */
function colour(root, who) {
  const probe = document.createElement("i");
  probe.className = `n-key n-${who}`;
  root.append(probe);
  const c = getComputedStyle(probe).backgroundColor;
  probe.remove();
  return c;
}

function tabs(block, choose) {
  block.querySelectorAll("[data-tab]").forEach((button, i, all) =>
    button.addEventListener("click", () => {
      all.forEach((b) => b.setAttribute("aria-pressed", b === button));
      choose(i, button.dataset.tab);
    }));
}

function counters(root) {
  root.querySelectorAll("[data-count]").forEach((el) => {
    if (still.matches) return;
    const end = +el.dataset.count, places = (el.dataset.count.split(".")[1] ?? "").length;
    const show = (t) => (el.textContent = t === 1 ? fmt(end) : (end * ease(t)).toLocaleString("en-US", { minimumFractionDigits: places, maximumFractionDigits: places }));
    whenSeen(el, () => {
      // The number keeps the room of its final figure, so that nothing beside it moves while it counts.
      el.style.minWidth = `${el.getBoundingClientRect().width}px`;
      run(1400, show, () => (el.style.minWidth = ""));
    }, 0.5);
  });
}

// ---- One second at real speed: a dot is 1,000 operations, and as many start each second as the server answered.

function race(block, root, data, redraw) {
  const CROSS = 2.4; // seconds from edge to edge
  const pause = block.querySelector("[data-pause]");
  let values = data.lanes[0].values, visible = false, paused = still.matches, id, last;
  const lanes = [...block.querySelectorAll("[data-who]")].map((el) => ({ el, who: el.dataset.who, canvas: el.querySelector("canvas"), rate: el.querySelector("[data-rate]"), dots: [], due: 0 }));
  const measure = () => lanes.forEach((l) => { Object.assign(l, canvasOf(l.canvas)); l.colour = colour(root, l.who); });
  // Every start is spread evenly over the height, so that a crowd stays countable.
  const add = (l, age) => { l.n = (l.n ?? 0) + 1; l.dots.push({ age, y: (l.n * 0.618034) % 1 }); };
  const fill = () => lanes.forEach((l) => {
    l.dots = []; l.due = 0;
    const perSecond = values[l.who] / 1000;
    for (let age = CROSS; age > 0; age -= 1 / perSecond) add(l, age);
  });
  const draw = () => lanes.forEach(({ ctx, w, h, dots, colour: c }) => {
    ctx.clearRect(0, 0, w, h);
    ctx.fillStyle = c;
    for (const d of dots) { ctx.beginPath(); ctx.arc((d.age / CROSS) * (w + 8) - 4, 7 + d.y * (h - 14), w < 500 ? 1.7 : 2.6, 0, 7); ctx.fill(); }
  });
  const frame = (now) => {
    const dt = Math.min(0.05, (now - (last ?? now)) / 1000);
    last = now;
    for (const l of lanes) {
      for (const d of l.dots) d.age += dt;
      l.dots = l.dots.filter((d) => d.age <= CROSS);
      l.due += (dt * values[l.who]) / 1000;
      for (; l.due >= 1; l.due--) add(l, (l.due - 1) / (values[l.who] / 1000));
    }
    draw();
    id = requestAnimationFrame(frame);
  };
  const go = () => { cancelAnimationFrame(id); last = undefined; if (visible && !paused) id = requestAnimationFrame(frame); pause.textContent = paused ? "Play" : "Pause"; };
  pause.hidden = false;
  pause.addEventListener("click", () => { paused = !paused; go(); });
  tabs(block, (i) => { values = data.lanes[i].values; lanes.forEach((l) => (l.rate.textContent = fmt(values[l.who]))); fill(); draw(); });
  new IntersectionObserver(([e]) => { visible = e.isIntersecting; go(); }).observe(block);
  measure(); fill(); draw(); go();
  redraw.push(() => { measure(); draw(); });
}

// ---- Fifteen questions, for as long as each of them took.

function replay(block, data) {
  const play = block.querySelector("[data-play]");
  const rows = [...block.querySelectorAll("tbody tr")].map((tr) => ["k", "m", "x"].map((c) => tr.querySelector(`[data-${c}]`)));
  const clocks = [...block.querySelectorAll("[data-who]")].map((el) => ({ clock: el.querySelector("[data-clock]"), fill: el.querySelector("[data-fill]") }));
  const speed = (x) => `${x >= 10 ? Math.round(x) : (Math.round(x * 10 + 1e-9) / 10).toFixed(1)}x`;
  let which = "plain", stop = () => {};
  const totals = () => [0, 1].map((s) => data.whole.reduce((t, q) => t + q[which][s], 0));
  const show = (ms) => {
    const all = totals();
    clocks.forEach((c, s) => {
      const t = Math.min(ms, all[s]);
      c.clock.textContent = fmt(Math.round(t));
      c.fill.style.transform = `scaleX(${t / Math.max(...all)})`;
      let end = 0;
      data.whole.forEach((q, i) => { end += q[which][s]; rows[i][s].classList.toggle("n-todo", ms < end - 1e-6); });
    });
    rows.forEach((r) => r[2].classList.toggle("n-todo", r[0].classList.contains("n-todo") || r[1].classList.contains("n-todo")));
  };
  const idle = () => { play.textContent = "Play again"; play.dataset.on = ""; };
  const start = () => {
    stop();
    const longest = Math.max(...totals());
    play.textContent = "Stop"; play.dataset.on = "1";
    stop = run(longest, (t) => show(t === 1 ? Infinity : t * longest), idle);
  };
  play.hidden = still.matches;
  whenSeen(block.querySelector(".n-clocks"), start, 1);
  play.addEventListener("click", () => { if (play.dataset.on) { stop(); show(Infinity); idle(); } else start(); });
  tabs(block, (_, id) => {
    stop(); idle(); which = id;
    data.whole.forEach((q, i) => {
      const [k, m] = q[which];
      rows[i][0].textContent = fmt(k); rows[i][1].textContent = fmt(m); rows[i][2].textContent = speed(m / k);
    });
    start();
  });
}

// ---- A square for each megabyte.

function memory(block, root, redraw) {
  const parts = [...block.querySelectorAll("[data-mb]")].map((el) => ({ canvas: el.querySelector("canvas"), mb: +el.dataset.mb, who: el.dataset.who }));
  let shown = still.matches ? 1 : 0;
  const measure = () => parts.forEach((p) => {
    const step = 13, w = p.canvas.getBoundingClientRect().width;
    p.across = Math.max(1, Math.floor((w + 3) / step));
    p.step = step;
    Object.assign(p, canvasOf(p.canvas, Math.ceil(p.mb / p.across) * step));
    p.colour = colour(root, p.who);
  });
  // The same number of squares a second for all, so the largest one takes longest to fill.
  const draw = () => {
    const most = Math.max(...parts.map((p) => p.mb));
    for (const p of parts) {
      p.ctx.clearRect(0, 0, p.w, p.h);
      p.ctx.fillStyle = p.colour;
      for (let i = 0; i < Math.min(p.mb, shown * most); i++) p.ctx.fillRect((i % p.across) * p.step, Math.floor(i / p.across) * p.step, 10, 10);
    }
  };
  measure(); draw();
  whenSeen(block, () => run(2600, (t) => { shown = t; draw(); }), 0.3);
  redraw.push(() => { measure(); draw(); });
}

// ---- Lines

const svg = (tag, attributes, parent, text) => {
  const el = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attributes)) el.setAttribute(k, v);
  if (text !== undefined) el.textContent = text;
  parent?.append(el);
  return el;
};

/** A chart of KalkiDB and MongoDB with a cross-hair. x and y give 0 to 1. Returns a function that draws a part of the lines, 0 to 1. */
function lines(box, { count, x, y, series, ticksX, ticksY, title, show, marks, ends }) {
  box.replaceChildren();
  const W = box.clientWidth, H = box.clientHeight;
  const left = 52, right = ends ? 12 : 8, top = 12, bottom = 30;
  const px = (i) => left + x(i) * (W - left - right), py = (v) => H - bottom - y(v) * (H - top - bottom);
  const picture = svg("svg", { viewBox: `0 0 ${W} ${H}`, "aria-hidden": "true" }, box);
  for (const [v, text] of ticksY) {
    svg("line", { class: "n-grid", x1: left, x2: W - right, y1: py(v), y2: py(v) }, picture);
    svg("text", { x: left - 8, y: py(v) + 4, "text-anchor": "end" }, picture, text);
  }
  ticksX.forEach(([i, text], n) => (n && n < ticksX.length - 1 && px(ticksX.at(-1)[0]) - px(i) < 70) || svg("text", { x: px(i), y: H - 8, "text-anchor": n === ticksX.length - 1 ? "end" : n ? "middle" : "start" }, picture, text));
  const cross = svg("line", { class: "n-cross", y1: top, y2: H - bottom, visibility: "hidden" }, picture);
  const drawn = ["mongodb", "kalkidb"].map((who) => {
    const g = svg("g", { class: `n-${who}` }, picture);
    const path = svg("path", { d: series[who].map((v, i) => `${i ? "L" : "M"}${px(i).toFixed(1)} ${py(v).toFixed(1)}`).join("") }, g);
    const length = path.getTotalLength();
    path.style.strokeDasharray = length;
    const dots = marks ? series[who].map((v, i) => svg("circle", { cx: px(i), cy: py(v), r: 5 }, g)) : [];
    const point = svg("circle", { r: 5, visibility: "hidden" }, g);
    return { who, path, length, dots, point };
  });
  const tip = document.createElement("div");
  tip.className = "n-tip"; tip.hidden = true;
  box.append(tip);
  const at = (i) => {
    cross.setAttribute("x1", px(i)); cross.setAttribute("x2", px(i)); cross.setAttribute("visibility", "visible");
    tip.replaceChildren(title(i));
    for (const who of ["kalkidb", "mongodb"]) {
      const line = document.createElement("span"), key = document.createElement("i"), b = document.createElement("b");
      key.className = `n-key n-${who}`; b.textContent = show(series[who][i]);
      line.append(key, b, names[who]); tip.append(line);
    }
    drawn.forEach((d) => { d.point.setAttribute("cx", px(i)); d.point.setAttribute("cy", py(series[d.who][i])); d.point.setAttribute("visibility", "visible"); });
    tip.hidden = false;
    tip.style.transform = `translate(${px(i) + 14 + tip.offsetWidth > W ? px(i) - 14 - tip.offsetWidth : px(i) + 14}px, ${top}px)`;
  };
  const leave = () => { tip.hidden = true; cross.setAttribute("visibility", "hidden"); drawn.forEach((d) => d.point.setAttribute("visibility", "hidden")); };
  let here = 0;
  const nearest = (e) => {
    const mouse = e.clientX - picture.getBoundingClientRect().left;
    here = 0;
    for (let i = 1; i < count; i++) if (Math.abs(px(i) - mouse) < Math.abs(px(here) - mouse)) here = i;
    at(here);
  };
  box.onpointermove = nearest; box.onpointerdown = nearest; box.onpointerleave = leave;
  box.tabIndex = 0;
  box.onfocus = () => { if (box.matches(":focus-visible")) at(here); };
  box.onblur = leave;
  box.onkeydown = (e) => {
    const move = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (!move) return;
    e.preventDefault();
    here = Math.max(0, Math.min(count - 1, here + move * (count > 50 ? 4 : 1)));
    at(here);
  };
  return (t) => drawn.forEach((d) => {
    d.path.style.strokeDashoffset = d.length * (1 - t);
    d.dots.forEach((dot, i) => (dot.style.opacity = t >= x(i) - 0.01 ? 1 : 0));
  });
}

function steady(block, data, redraw) {
  const { step, kalkidb, mongodb } = data.timeline;
  const box = block.querySelector("[data-chart]"), play = block.querySelector("[data-play]");
  const count = kalkidb.length, LOW = 0.03, HIGH = 100;
  let draw, shown = 0, stop = () => {};
  const build = () => {
    draw = lines(box, {
      count, series: { kalkidb: kalkidb.map((p) => p[0]), mongodb: mongodb.map((p) => p[0]) },
      x: (i) => i / (count - 1), y: (v) => Math.log(v / LOW) / Math.log(HIGH / LOW),
      ticksY: [[0.1, "0.1 ms"], [1, "1 ms"], [10, "10 ms"], [100, "100 ms"]],
      ticksX: [0, 30, 60, 90, 130].map((s) => [Math.min(count - 1, s / step), `${s} s`]),
      title: (i) => `After ${fmt(i * step)} s`, show: (v) => `${fmt(v)} ms`,
    });
    draw(shown);
  };
  const start = () => { stop(); stop = run(6500, (t) => draw((shown = t))); };
  build();
  play.hidden = still.matches;
  play.addEventListener("click", start);
  whenSeen(box, start, 0.4);
  redraw.push(build);
}

function growth(block, data, redraw) {
  const { sizes, measures } = data.growth;
  const box = block.querySelector("[data-chart]"), what = block.querySelector("[data-what]");
  box.setAttribute("role", "img");
  const short = (n) => (n >= 1e6 ? `${n / 1e6}M` : n >= 1e3 ? `${n / 1e3}K` : `${n}`);
  let now = measures[0], draw, shown = 0, stop = () => {};
  const build = () => {
    const unit = { "per second": "/s", MB: " MB", s: " s" }[now.unit];
    const most = Math.max(...now.kalkidb, ...now.mongodb);
    const size = 10 ** Math.floor(Math.log10(most / 4));
    const step = [1, 2, 2.5, 5, 10].map((m) => m * size).find((s) => s * 4 >= most);
    const spots = sizes.map((s) => Math.log10(s / sizes[0]) / Math.log10(sizes.at(-1) / sizes[0]));
    what.textContent = `${now.what}. ${now.better === "higher" ? "Higher" : "Lower"} is better.`;
    box.setAttribute("aria-label", `${now.what}. ${sizes.map((s, i) => `${short(s)} documents: KalkiDB ${fmt(now.kalkidb[i])}${unit}, MongoDB ${fmt(now.mongodb[i])}${unit}`).join(". ")}`);
    draw = lines(box, {
      count: sizes.length, series: now, marks: true, ends: true,
      x: (i) => spots[i], y: (v) => v / (step * 4),
      ticksY: [0, 1, 2, 3, 4].map((n) => [n * step, now.unit === "s" ? `${n * step} s` : short(n * step)]),
      ticksX: sizes.map((s, i) => [i, short(s)]),
      title: (i) => `${fmt(sizes[i])} documents`, show: (v) => `${fmt(v)}${unit}`,
    });
    draw(shown);
  };
  const start = () => { stop(); stop = run(1300, (t) => draw((shown = ease(t)))); };
  build();
  tabs(block, (i) => { now = measures[i]; shown = 0; build(); start(); });
  whenSeen(box, start, 0.4);
  redraw.push(build);
}

/** A table that is wider than its box can be scrolled with the keyboard too. One that fits is no stop for the Tab key. */
function scrollers(root) {
  const watch = new ResizeObserver((entries) => entries.forEach(({ target: box }) => {
    const wide = box.scrollWidth > box.clientWidth;
    for (const [name, value] of [["tabindex", "0"], ["role", "region"], ["aria-label", box.dataset.name]])
      if (wide) box.setAttribute(name, value); else box.removeAttribute(name);
  }));
  root.querySelectorAll(".n-scroll").forEach((box) => watch.observe(box));
}

/** Marks in the list of groups the one that is being read. */
function jumps(root) {
  const nav = root.querySelector(".n-jump");
  if (!nav) return;
  const list = nav.querySelector("ul"), links = [...nav.querySelectorAll("a")];
  const parts = links.map((a) => root.querySelector(a.hash));
  let now, waiting = false;
  const mark = () => {
    waiting = false;
    const line = nav.getBoundingClientRect().bottom + 48;
    const next = links[parts.findLastIndex((p) => p.getBoundingClientRect().top <= line)];
    if (next === now) return;
    now?.removeAttribute("aria-current");
    next?.setAttribute("aria-current", "true");
    now = next;
    if (next) list.scrollTo({ left: next.offsetLeft - (list.clientWidth - next.offsetWidth) / 2 });
  };
  addEventListener("scroll", () => { if (!waiting) { waiting = true; requestAnimationFrame(mark); } }, { passive: true });
  mark();
}

for (const root of document.querySelectorAll(".numbers")) {
  root.dataset.live = "";
  counters(root);
  scrollers(root);
  root.querySelectorAll(".n-pair").forEach((p) => { p.querySelectorAll(".n-fill").forEach((f, i) => f.style.setProperty("--i", i)); reveal(p, 0.6); });
  jumps(root);
  const source = root.querySelector("[data-numbers]");
  if (!source) continue;
  const data = JSON.parse(source.textContent), redraw = [];
  const part = (name) => root.querySelector(`[data-${name}]`);
  race(part("race"), root, data, redraw);
  root.querySelectorAll(".n-work").forEach((w) => { w.querySelectorAll(".n-fill").forEach((f, i) => f.style.setProperty("--i", i)); reveal(w, 0.4); });
  replay(part("replay"), data);
  memory(part("memory"), root, redraw);
  steady(part("steady"), data, redraw);
  growth(part("growth"), data, redraw);
  root.querySelectorAll(".n-area").forEach((a) => { a.querySelectorAll(".n-cells i").forEach((c, i) => c.style.setProperty("--i", i)); reveal(a, 0.2); });
  root.querySelectorAll(".n-dots").forEach((d) => reveal(d, 0.5));
  const behind = part("behind");
  behind.closest("label").hidden = false;
  behind.addEventListener("change", () => part("every").toggleAttribute("data-only-behind", behind.checked));

  const again = () => redraw.forEach((f) => f());
  let width = root.clientWidth;
  new ResizeObserver(() => { if (root.clientWidth !== width) { width = root.clientWidth; again(); } }).observe(root);
  new MutationObserver(again).observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", again);
}

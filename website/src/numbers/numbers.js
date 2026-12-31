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
  whenSeen(element, () => play(element), threshold);
}

/** Lets the marks of an element take their places, from the start. */
function play(element) {
  if (still.matches) return;
  delete element.dataset.seen;
  element.dataset.wait = "";
  void element.offsetWidth;
  element.dataset.seen = "";
  void element.offsetWidth;
  delete element.dataset.wait;
}

function canvasOf(canvas) {
  const { width: w, height: h } = canvas.getBoundingClientRect();
  const scale = Math.min(3, devicePixelRatio || 1);
  canvas.width = Math.round(w * scale);
  canvas.height = Math.round(h * scale);
  const ctx = canvas.getContext("2d");
  ctx.scale(scale, scale);
  return { ctx, w, h };
}

/** The colour that a class of numbers.css stands for, on the ground and in the theme where the element stands. */
function colour(inside, who) {
  const probe = document.createElement("i");
  probe.className = `n-key n-${who}`;
  inside.append(probe);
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

// ---- Amounts as marks that can be counted. A dot is 1,000 answers and a square a megabyte.
// In "One second" the marks appear as fast as the server answered: all of them in exactly one second.

function units(block, redraw) {
  const per = +block.dataset.per, ms = +block.dataset.ms, move = "move" in block.dataset, round = per > 1;
  const again = block.querySelector("[data-again]"), verdict = block.querySelector("[data-times]"), choices = [...block.querySelectorAll("[data-tab]")];
  const lanes = [...block.querySelectorAll("[data-who]")].map((el) => {
    const rate = el.querySelector("[data-rate]");
    return { el, who: el.dataset.who, canvas: el.querySelector("canvas"), rate, value: +rate.textContent.replaceAll(",", ""), from: 0 };
  });
  let stop = () => {}, shown = 1;
  const measure = () => lanes.forEach((l) => {
    Object.assign(l, canvasOf(l.canvas));
    const style = getComputedStyle(l.canvas);
    l.rows = +style.getPropertyValue("--rows"); l.across = +style.getPropertyValue("--across");
    l.colour = colour(l.el, l.who); l.empty = style.getPropertyValue("--empty") && colour(l.el, "empty");
  });
  const draw = () => lanes.forEach(({ ctx, w, h, rows, across, colour: on, empty, from, value }) => {
    const step = w / across, size = step * (round ? 0.68 : step > 6 ? 0.8 : 0.74), marks = (from + (value - from) * shown) / per;
    ctx.clearRect(0, 0, w, h);
    for (const [colour, first, last] of [[on, 0, Math.round(marks)], [empty, Math.round(marks), rows * across]]) {
      if (!colour) continue;
      ctx.fillStyle = colour;
      ctx.beginPath();
      for (let i = first; i < last; i++) {
        const x = Math.floor(i / rows) * step, y = (i % rows) * step;
        if (round) { ctx.moveTo(x + size, y + size / 2); ctx.arc(x + size / 2, y + size / 2, size / 2, 0, 7); }
        else ctx.rect(x, y, size, size);
      }
      ctx.fill();
    }
  });
  const text = (l, t) => (l.rate.textContent = t === 1 ? fmt(l.value) : fmt(Math.round(l.from + (l.value - l.from) * t)));
  const step = (t) => { shown = t; draw(); lanes.forEach((l) => text(l, t)); };
  const start = () => {
    stop();
    stop = run(ms, (t) => step(move ? ease(t) : t), () => { if (again) again.disabled = false; });
    if (again && !still.matches) again.disabled = true;
  };
  tabs(block, (i) => {
    const values = JSON.parse(choices[i].dataset.values);
    lanes.forEach((l) => { l.from = move ? l.from + (l.value - l.from) * shown : 0; l.value = values[l.who]; });
    if (verdict) verdict.textContent = choices[i].dataset.lead;
    shown = 0;
    start();
  });
  if (again) { again.hidden = still.matches; again.addEventListener("click", start); }
  measure(); draw();
  if (!still.matches) {
    // The final amounts stand there until the block comes into view, then they are counted once.
    whenSeen(block.querySelector(".n-lane"), start, 0.6);
  }
  redraw.push(() => { measure(); draw(); });
}

/** Two tables of the same work: the tabs choose one. */
function work(block) {
  const views = [...block.querySelectorAll("[data-view]")];
  tabs(block, (_, id) => views.forEach((v) => {
    v.toggleAttribute("data-off", v.dataset.view !== id);
    if (v.dataset.view === id) play(v.querySelector("table"));
  }));
}

// ---- Fifteen questions, for as long as each of them took.

function replay(block, data) {
  const button = block.querySelector("[data-play]");
  const rows = [...block.querySelectorAll("[data-queries] tbody tr")].map((tr) => ["k", "m", "x"].map((c) => tr.querySelector(`[data-${c}]`)));
  const asked = [...block.querySelectorAll("[data-queries] tbody th")].map((th) => th.textContent);
  const clocks = [...block.querySelectorAll("[data-who]")].map((el) => ({ clock: el.querySelector("[data-clock]"), now: el.querySelector("[data-now]"), parts: [...el.querySelectorAll(".n-track i")] }));
  const speed = (x) => `${x >= 10 ? Math.round(x) : (Math.round(x * 10 + 1e-9) / 10).toFixed(1)}x`;
  let which = "plain", stop = () => {};
  const totals = () => [0, 1].map((s) => data.whole.reduce((t, q) => t + q[which][s], 0));
  const show = (ms) => {
    const all = totals();
    clocks.forEach((c, s) => {
      c.clock.textContent = fmt(Math.round(Math.min(ms, all[s])));
      let end = 0, busy = -1;
      data.whole.forEach((q, i) => {
        const time = q[which][s], begin = end;
        end += time;
        const todo = ms < end - 1e-6;
        if (todo && busy < 0) busy = i;
        rows[i][s].classList.toggle("n-todo", todo);
        c.parts[i].style.transform = `scaleX(${Math.max(0, Math.min(1, (ms - begin) / time))})`;
      });
      c.now.textContent = busy < 0 ? `All ${asked.length} answered` : `${busy + 1} of ${asked.length}: ${asked[busy]}`;
    });
    rows.forEach((r) => r[2].classList.toggle("n-todo", r[0].classList.contains("n-todo") || r[1].classList.contains("n-todo")));
  };
  const idle = () => { button.textContent = "Play again"; button.dataset.on = ""; };
  const start = () => {
    stop();
    const longest = Math.max(...totals());
    button.textContent = "Stop"; button.dataset.on = "1";
    stop = run(longest, (t) => show(t === 1 ? Infinity : t * longest), idle);
  };
  button.hidden = still.matches;
  whenSeen(block.querySelector(".n-clocks"), start, 0.8);
  button.addEventListener("click", () => { if (button.dataset.on) { stop(); show(Infinity); idle(); } else start(); });
  tabs(block, (_, id) => {
    stop(); idle(); which = id;
    const longest = Math.max(...totals());
    data.whole.forEach((q, i) => {
      const [k, m] = q[which];
      rows[i][0].textContent = fmt(k); rows[i][1].textContent = fmt(m); rows[i][2].textContent = speed(m / k);
      clocks.forEach((c, s) => (c.parts[i].style.width = `${(100 * q[which][s]) / longest}%`));
    });
    start();
  });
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
  let draw, shown = still.matches ? 1 : 0, stop = () => {};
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
  let now = measures[0], draw, shown = still.matches ? 1 : 0, stop = () => {};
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
  root.querySelectorAll(".n-cells").forEach((cells) => [...cells.children].forEach((c, i) => c.style.setProperty("--i", i)));
  root.querySelectorAll("[data-reveal]").forEach((el) => reveal(el, 0.25));
  const redraw = [];
  root.querySelectorAll("[data-units]").forEach((block) => units(block, redraw));
  jumps(root);
  const source = root.querySelector("[data-numbers]");
  if (source) {
    const data = JSON.parse(source.textContent);
    const part = (name) => root.querySelector(`[data-${name}]`);
    work(part("work"));
    replay(part("replay"), data);
    steady(part("steady"), data, redraw);
    growth(part("growth"), data, redraw);
    const behind = part("behind");
    behind.closest("label").hidden = false;
    behind.addEventListener("change", () => part("every").toggleAttribute("data-only-behind", behind.checked));
  }

  const again = () => redraw.forEach((f) => f());
  let width = root.clientWidth;
  new ResizeObserver(() => { if (root.clientWidth !== width) { width = root.clientWidth; again(); } }).observe(root);
  new MutationObserver(again).observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", again);
}

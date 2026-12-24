"use strict";
{
  const { ICON, hold } = window.kit;
  const $ = (s, e = document) => e.querySelector(s), $$ = (s, e = document) => [...e.querySelectorAll(s)];
  const calm = matchMedia("(prefers-reduced-motion: reduce)"), root = document.documentElement;
  const NUM = { a: 1, v: 2, m: 3, c: 4, x: 5 };

  // ---- The windows -------------------------------------------------------
  const tick = (round) => `<svg viewBox="0 0 26 26" aria-hidden="true"><rect class="b" x="1" y="1" width="24" height="24" rx="${round}"/><rect class="o" x="1" y="1" width="24" height="24" rx="${round}"/><path class="v" d="M7.5 13.5l4 4 7-8.5"/></svg>`;
  const row = (label, on, round) => `<button class="row" role="checkbox" aria-checked="${on}">${tick(round)}<span>${label}</span></button>`;
  const seg = (names, on) => `<div class="foot"><div class="seg" role="group" aria-label="Shape">${names.map((x, i) => `<button aria-pressed="${i === on}">${x}</button>`).join("")}</div></div>`;
  const main = (n, label, more = "") => `<button class="main" data-glass="${n}" data-tint="1.7" data-alive=".55" ${more}>${label}</button>`;
  const VIEWS = {
    my_example: { n: 1, title: "What it shows", lead: "One sentence that says what to try and what will happen.",
      body: `<div class="show"><div class="count"><span>3</span></div></div>` + `<div class="foot"><button class="btn l tone" data-by="-1">${ICON("minus")}Less</button><button class="btn l lit" data-by="1">${ICON("plus")}More</button></div>` },
    checkbox: { n: 1, title: "Checkbox", lead: "Press a row, or Tab to it and press Space.",
      body: `<div class="show"><div class="rows">${row("Wi-Fi", true, 8)}${row("Bluetooth", false, 8)}${row("Location", true, 8)}</div></div>` },
    todo: { n: 2, title: "Todo", lead: "A whole app in byld, with no Rust.",
      body: `<div class="show app"><div class="rows">${row("Buy coffee", true, 12)}${row("Review the pull request", false, 12)}${row("Water the plants", false, 12)}</div><form class="new"><input aria-label="New task" placeholder="New task" maxlength="40"><button class="btn lit">Add</button></form></div>` },
    shadows: { n: 3, title: "Shadows", lead: "Four ways to write one. Hover a card to lift it.",
      body: `<div class="show"><div class="cards"><div>Preset<small>One word</small></div><div>Offset<small>Down, and soft</small></div><div>Layers<small>Two together</small></div><div>Light<small>In colour</small></div></div></div>` },
    modal_dialog: { n: 4, title: "Modal dialog", lead: "The button opens into the dialog, and the dialog closes into it.",
      body: `<div class="show"><div class="orders"><article><div>Order 1042<small>2 items, packed</small></div>${main(4, "Ship", "data-open")}</article><article><div>Order 1043<small>1 item, waiting</small></div></article></div></div><div class="veil"></div><div class="layer" data-glass="story"><div class="dialog" data-pane="4" role="dialog" aria-label="Ship order 1042"><h4>Ship order 1042</h4><p>The buyer gets a message with the tracking number.</p><div><button class="quiet" data-glass="4" data-close>Not yet</button>${main(4, "Ship it", "data-close")}</div></div><span class="ghost" aria-hidden="true">Ship</span></div>` },
    shape_morph: { n: 5, title: "Shapes that morph", lead: "Pick a shape, and it flows from the one before.",
      body: `<div class="show"><canvas class="shape" role="img" aria-label="The shape"></canvas></div>` + seg(["Star", "Hexagon", "Flower"], 2) },
  };
  const win = (name, wide) => {
    const v = VIEWS[name];
    return `<article class="win${wide ? " wide" : ""}" data-name="${name}" style="--g:var(--g${v.n});--s:var(--s${v.n});--tx:var(--t${v.n})">
<div class="folder"><img src="../../../assets/brand/byard-mark-dark.svg" alt=""><button class="ib" aria-label="Light or dark" data-scheme><svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="6.5" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M8 1.5a6.5 6.5 0 0 1 0 13z" fill="currentColor"/></svg></button></div>
<div class="title"><h3>${v.title}</h3><p>${v.lead}</p></div>
<div class="stage" data-glass="${v.n}">${v.body}</div></article>`;
  };
  $("#windows").innerHTML = Object.keys(VIEWS).map((n) => win(n)).join("");
  $("#wide").innerHTML = win("shape_morph", true);

  $$("[data-scheme]").forEach((b) => b.addEventListener("click", () => {
    root.dataset.theme = root.dataset.theme === "dark" ? "light" : "dark";
  }));

  // ---- What moves, over the shared glass ---------------------------------
  let kit = null;
  const dropOf = (el) => kit && kit.drops.find((d) => d.el === el);
  const reds = []; // things to draw again when the scheme changes

  // Less and more are two actions, so they are buttons. Holding one repeats it.
  function counter(w) {
    let n = 3, timer = 0;
    const box = $(".count", w);
    const add = (by) => {
      const old = box.lastElementChild, now = document.createElement("span");
      n += by;
      now.textContent = n;
      box.append(now);
      const o = { duration: calm.matches ? 1 : 360, easing: "cubic-bezier(.2,1.2,.4,1)", fill: "both" };
      now.animate([{ translate: `0 ${by * 45}%`, opacity: 0 }, { translate: "0 0", opacity: 1 }], o);
      old.animate([{ translate: "0 0", opacity: 1 }, { translate: `0 ${-by * 45}%`, opacity: 0 }], o).finished.then(() => old.remove());
    };
    for (const b of $$("[data-by]", w)) hold(b, () => add(+b.dataset.by));
  }

  function rows(w) {
    $(".rows", w).addEventListener("click", (e) => {
      const b = e.target.closest("[role=checkbox]");
      if (b) b.setAttribute("aria-checked", b.getAttribute("aria-checked") !== "true");
    });
  }


  // The button is the dialog: one spring takes its shape, its tint, its words and
  // the blur behind it from one to the other, so nothing is ever left on its own.
  function dialog(w) {
    const stage = $(".stage", w), layer = $(".layer", w), box = $(".dialog", w), ghost = $(".ghost", w), veil = $(".veil", w), from = $("[data-open]", w);
    const d = dropOf(layer), mix = (a, b, k) => a + (b - a) * k, ramp = (a, b, k) => Math.min(1, Math.max(0, (k - a) / (b - a)));
    let far = [0, 0, 0, 0], open = false;
    const show = (yes) => { stage.classList.toggle("open", yes); };
    const focus = (el) => el.focus({ preventScroll: true, focusVisible: false });
    let go = (yes) => show(yes);
    if (d) {
      const [p] = d.panes, k = kit.spring(0, 175, 0.84, 0.0006);
      p.fixed = d.always = true;
      for (const n of $$("[data-glass]", box)) dropOf(n).always = true;
      d.springs.push(k);
      d.before = () => {
        const v = k.v, W = box.offsetWidth, H = box.offsetHeight;
        const [x, y, a, b] = far.map((f) => mix(f, 0, v)), r = mix(22, 36, v);
        [[p.x, x], [p.y, y], [p.w, a], [p.h, b], [p.r, r], [p.tint, mix(1.7, 0, ramp(0, 0.7, v))]].forEach(([s, to]) => kit.jump(s, to));
        d.alive = mix(0.55, 0, ramp(0, 0.8, v));
        const rest = v === 0 && !k.t, done = v === 1 && k.t === 1;
        stage.classList.toggle("moving", !rest);
        // The words grow with the glass, so its edge never cuts them.
        const s = (W / 2 + a) / (W / 2);
        box.style.transform = done ? "" : `translate(${x}px,${y}px) scale(${s})`;
        box.style.clipPath = done ? "" : `inset(${Math.max(0, H / 2 - (H / 2 + b) / s)}px ${Math.max(0, W / 2 - (W / 2 + a) / s)}px round ${r / s}px)`;
        box.style.opacity = ramp(0.28, 0.72, v);
        ghost.style.transform = `translate(${x}px,${y}px) scale(${mix(1, 1.25, v)})`;
        ghost.style.opacity = 1 - ramp(0.02, 0.35, v);
        const q = ramp(0, 1, v);
        veil.style.backdropFilter = veil.style.webkitBackdropFilter = q ? `blur(${q * 14}px) saturate(${1 + q * 0.5})` : "none";
        veil.style.opacity = q ? 1 : 0;
        veil.style.setProperty("--q", q);
      };
      go = (yes) => {
        const a = from.getBoundingClientRect(), l = layer.getBoundingClientRect(), W = box.offsetWidth, H = box.offsetHeight;
        far = [a.x + a.width / 2 - l.x - l.width / 2, a.y + a.height / 2 - l.y - l.height / 2, (a.width - W) / 2, (a.height - H) / 2];
        show(yes);
        k.t = yes ? 1 : 0;
        d.wake();
      };
      d.draw();
    }
    const set = (yes) => { open = yes; layer.toggleAttribute("inert", !yes); go(yes); };
    layer.toggleAttribute("inert", true);
    from.addEventListener("click", () => { set(true); focus($(".main", box)); });
    const close = () => { if (open) { set(false); focus(from); } };
    $$("[data-close]", w).forEach((b) => b.addEventListener("click", close));
    veil.addEventListener("click", close);
    w.addEventListener("keydown", (e) => { if (e.key === "Escape") close(); });
  }

  // A glass button gives a little under the finger.
  function presses() {
    for (const b of $$(".main, .quiet")) {
      const d = dropOf(b);
      if (!d) continue;
      const [p] = d.panes, to = (w, h) => { p.w.t = w; p.h.t = h; d.wake(); };
      b.addEventListener("pointerdown", () => to(-3, -2));
      for (const n of ["pointerup", "pointerleave", "pointercancel"]) b.addEventListener(n, () => to(0, 0));
    }
  }

  // Polar outlines, blended by one number that a spring moves.
  const TURN = Math.PI * 2, STEPS = 360;
  const star = (a) => { const s = TURN / 5, q = Math.abs(((a + TURN) % s) - s / 2) / (s / 2); return 0.52 + 0.48 * q ** 1.7; };
  const hexagon = (a) => { const s = TURN / 6, q = ((a + TURN) % s) - s / 2; return Math.min(0.87 / Math.cos(q), 0.955) * 1.02; };
  const flower = (a) => 0.86 + 0.13 * Math.cos(8 * a);
  const soften = (f) => { const v = Array.from({ length: STEPS }, (_, i) => f((i / STEPS) * TURN)); return v.map((_, i) => { let t = 0; for (let j = -6; j <= 6; j++) t += v[(i + j + STEPS) % STEPS]; return t / 13; }); };
  const OUT = [star, hexagon, flower].map(soften);
  function shape(w) {
    const c = $(".shape", w), pen = c.getContext("2d"), s = { v: 2, d: 0, t: 2 };
    let frame = 0, last = 0;
    const draw = () => {
      const r = Math.min(devicePixelRatio || 1, 2), size = 280;
      if (c.width !== size * r) c.width = c.height = size * r;
      const v = Math.max(0, Math.min(2, s.v)), a = Math.min(1, Math.floor(v)), f = v - a, over = 1 + (s.v - v) * 0.35 + s.d * 0.006;
      const dark = root.dataset.theme !== "light", path = new Path2D();
      for (let i = 0; i <= STEPS; i++) {
        const k = i % STEPS, q = 102 * over * (OUT[a][k] * (1 - f) + OUT[a + 1][k] * f), t = (i / STEPS) * TURN - Math.PI / 2;
        path.lineTo(140 + Math.cos(t) * q, 140 + Math.sin(t) * q);
      }
      pen.setTransform(r, 0, 0, r, 0, 0);
      pen.clearRect(0, 0, size, size);
      const own = dark ? "#8b2eff" : "#8b2eff";
      pen.save();
      pen.shadowColor = dark ? "#8b2effb0" : "#8b2eff70";
      pen.shadowBlur = 34 * r;
      pen.fillStyle = own;
      pen.fill(path);
      pen.restore();
      // The body lets light in from the upper left and gives it back at the edge.
      pen.save();
      pen.clip(path);
      const g = pen.createLinearGradient(50, 40, 230, 240);
      g.addColorStop(0, "#b87bff"); g.addColorStop(0.5, "#8b2eff"); g.addColorStop(1, "#6a14d8");
      pen.fillStyle = g;
      pen.fillRect(0, 0, size, size);
      pen.lineJoin = "round";
      for (const [wide, alpha] of [[26, 0.06], [16, 0.08], [8, 0.13], [2.4, 0.6]]) {
        const e = pen.createLinearGradient(60, 50, 220, 230);
        e.addColorStop(0, `rgba(255,255,255,${alpha})`); e.addColorStop(0.5, `rgba(255,255,255,${alpha * 0.12})`); e.addColorStop(1, `rgba(255,190,255,${alpha * 0.75})`);
        pen.strokeStyle = e; pen.lineWidth = wide; pen.stroke(path);
      }
      pen.restore();
    };
    const run = (now) => {
      const dt = Math.min(last ? (now - last) / 1000 : 0.016, 0.034);
      last = now;
      if (calm.matches) { s.v = s.t; s.d = 0; }
      for (let left = dt; left > 0; left -= 0.004) { const h = Math.min(left, 0.004); s.d += (150 * (s.t - s.v) - 15 * s.d) * h; s.v += s.d * h; }
      if (Math.abs(s.t - s.v) < 0.001 && Math.abs(s.d) < 0.01) { s.v = s.t; s.d = 0; }
      draw();
      if (s.v !== s.t || s.d) frame = requestAnimationFrame(run); else { frame = 0; last = 0; }
    };
    draw();
    reds.push(draw);
    $$(".seg button", w).forEach((b, i, all) => b.addEventListener("click", () => { all.forEach((x) => x.setAttribute("aria-pressed", x === b)); s.t = i; if (!frame) frame = requestAnimationFrame(run); }));
  }

  // The focus ring is for the keyboard.
  addEventListener("keydown", () => root.classList.add("keys"), true);
  addEventListener("pointerdown", () => root.classList.remove("keys"), true);

  let begun = false;
  function begin() {
    if (begun) return;
    begun = true;
    kit = window.glass || null;
    for (const w of $$(".win")) {
      ({
        my_example: counter,
        checkbox: () => rows(w),
        todo: () => {
          rows(w);
          $(".new", w).addEventListener("submit", (e) => {
            e.preventDefault();
            const input = $("input", w), open = $$("[role=checkbox]", w).find((b) => b.getAttribute("aria-checked") === "true");
            // A finished task makes room for the new one.
            if (!input.value.trim() || !open) return;
            $("span", open).textContent = input.value.trim();
            open.click();
            input.value = "";
          });
        },
        shadows: () => {},
        modal_dialog: dialog,
        shape_morph: shape,
      })[w.dataset.name](w);
    }
    presses();
    new MutationObserver(() => reds.forEach((f) => f())).observe(root, { attributes: true, attributeFilter: ["data-theme"] });
  }
  addEventListener("glass", begin, { once: true });
  addEventListener("load", () => setTimeout(begin, 1500));

  // ---- Measures and what the engine has ----------------------------------
  const SIZES = [
    ["Window", "440 × 720, 24 of padding, 20 between parts", "The theme's light falls from the top left, at 30%", "From 760 px, two columns: 264 and the rest"],
    ["Stage", "Radius 30, corner exponent 2.5", "Clear, with light only in the two corners that face it", "The edge nearest the pointer takes the five lights and keeps its shape"],
    ["Selector", "One piece, 46 tall, radius 23, options of one width", "Opaque, with the theme's light on the chosen one", "The light travels to the next in 460 ms"],
    ["Row", "60 tall, 6 apart, radius 18", "Opaque", "Checked: radius 30 and the theme's light, with a lit edge"],
    ["Button", "44 tall, radius 22, 20 of padding", "Lit: a hot edge on two corners and a halo. The others are opaque", "Gives to 96.5%; light enters at the finger and runs round the edge in 820 ms"],
    ["Value strip", "40 tall, radius 12, a line 3 wide", "The line lights what is behind it", "The line grows to 4 and the ticks appear"],
    ["Switch", "52 × 30, radius 10, a light 4 × 14", "Off, the light is grey and on the left", "It crosses 26 px and lights the glass"],
    ["Aurora", "A fifth is left at 40% of the height, nothing at 60%", "Out", "Up while something works, back to the theme's light as it leaves"],
    ["Dialog", "304 wide, radius 36: the button's plus 14 of padding", "Blurs what is behind by 14 px, saturation 1.5", "The button becomes it on one spring: 175 / 0.84"],
  ];
  $("#sizes tbody").innerHTML = SIZES.map((r) => `<tr>${r.map((c) => `<td>${c}</td>`).join("")}</tr>`).join("");
  const YES = "light-dark(#0b6e42,#4be38a)", PART = "light-dark(#855000,#ffc45c)", NO = "light-dark(#b32a1b,#ff8a7d)";
  const GAPS = [
    [NO, "Missing", "An edge that is light", "A border with a ramp: almost white on the two corners that face the light, faint between them. Today a border has one flat colour."],
    [NO, "Missing", "Light inwards", "Glass and every lit control have it. The engine's shadows only go outwards."],
    [NO, "Missing", "Light that follows the pointer", "The engine reports the movement, but no material receives it."],
    [NO, "Missing", "A press that runs round the edge", "The ink there is today is a circle of one colour growing inside. It does not reach the edge or break into five."],
    [NO, "Missing", "Aurora", "A field whose edge drifts and whose colour travels. A gradient has three colours, and a shader of one's own needs an app with Rust."],
    [NO, "Missing", "The halo of an outline", "The loader and the ring glow along their stroke. A Canvas shape gives no light around it."],
    [NO, "Missing", "From button to dialog", "An element born where another one is. The RFCs put it off; the size and position springs it needs do exist."],
    [NO, "Missing", "Reduced motion", "The engine does not read the system's setting. The design respects it."],
    [PART, "Partly", "Five lights in one gradient", "The conic one and the ramp along a stroke exist, with three colours."],
    [PART, "Partly", "Frosted glass", "Blur and tint are there. It cannot follow a shape that is changing, as the dialog's does."],
    [PART, "Partly", "A shape with its own light", "The morph is there. The lit edge is not."],
    [YES, "Ready", "Halos", "Several coloured shadows on one element, moved by springs."],
    [YES, "Ready", "Springs, colour and scheme", "Corners, colour, scale and position. Light and dark cross-fade."],
    [YES, "Ready", "Type", "Mona Sans, with its weight and width axes."],
  ];
  $("#gaps").innerHTML = GAPS.map(([c, s, t, p]) => `<li style="--c:${c}"><i>${s}</i><b>${t}</b><p>${p}</p></li>`).join("");
}

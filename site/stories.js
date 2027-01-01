// Two stories told on the glass of glass.js.
//
// The layers: your views give off the mark's five lights. In other stacks each
// layer in between keeps one, and none is left for the GPU. With Byard the
// layers dry up, what is yours closes up, and all five get through.
//
// The line: a counter and the engine that draws it. A press on its button is
// found by Atlas, changes the state in the Evaluator, is laid out by Atlas,
// changes threads in the Relay and is drawn by the Encoder into the picture that
// was pressed. As in the engine, the threads overlap, and the Relay keeps only
// the latest frame.

(() => {
  "use strict";
  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  const wait = (ms) => new Promise((r) => setTimeout(r, calm.matches ? 0 : ms));
  const once = (el, part, run) => new IntersectionObserver(([e], self) => {
    if (!e.isIntersecting) return;
    self.disconnect();
    run();
  }, { threshold: part }).observe(el);

  function layers(drop, { spring, jump }) {
    const figure = drop.el.closest(".layers"), tells = figure.querySelector(".tells");
    const [others, ours] = figure.querySelectorAll(".flip button");
    const panes = drop.panes, [views, ...rest] = panes, gone = rest.slice(0, 5), [rust, gpu] = rest.slice(5);
    const keep = [views, rust, gpu];
    const SAYS = document.documentElement.lang === "es" ? [
      "Cada capa intermedia retiene parte de la luz. No queda nada para la GPU.",
      "Sin capas intermedias, toda la luz pasa por tus vistas, tu lógica y la GPU.",
    ] : [
      "Every layer in between keeps some of the light. None of it is left for the GPU.",
      "Nothing in between, so all of it gets through: your views, your logic and the GPU.",
    ];
    // How far down each ray is, where it stops, and how bright the source is.
    const front = gone.map(() => 0);
    let stop = gone.map(() => 0), lit = 0, turn = 0;
    gone.forEach((p) => { p.fixed = true; });

    const mid = (p) => p.box[1] + p.y.v;
    // Each ray has its lane; with nothing in between they share one.
    const lane = gone.map((_, i) => spring(0, 120 - i * 9, 0.72)), fan = spring(0, 42, 1, 0.002);
    drop.springs.push(...lane, fan);
    const left = () => views.box[0] - views.box[2], wide = () => views.box[2] * 2;
    const apart = (i) => left() + wide() * (0.62 + i * 0.075), together = (i) => left() + wide() * 0.62 + (i - 2) * 1.1;
    drop.over.push((d) => {
      if (!lit || !views.box[2]) return;
      const top = mid(views);
      d.rays({
        x: lane.map((s) => s.v), start: top, end: front.map((y) => Math.max(top, y)),
        leave: mid(gpu) + gpu.box[3] + gpu.h.v, fan: fan.v, power: lit,
      });
    });
    // The rays move at one speed, so glass.js is told they are not done yet.
    const springs = drop.step.bind(drop);
    drop.step = (dt) => {
      let moving = springs(dt);
      const speed = calm.matches ? 1e9 : 460;
      front.forEach((y, i) => {
        if (y >= stop[i]) return;
        front[i] = Math.min(stop[i], y + speed * dt);
        moving = true;
      });
      return moving;
    };

    const press = (i) => { others.setAttribute("aria-pressed", String(!i)); ours.setAttribute("aria-pressed", String(!!i)); };
    async function other() {
      const mine = ++turn;
      press(0);
      tells.textContent = SAYS[0];
      drop.melt.t = 0;
      lit = 0;
      fan.t = 0;
      for (const p of panes) {
        p.x.t = p.y.t = p.w.t = p.h.t = 0;
        p.here.t = 1;
        p.tint.t = 0;
        p.el.style.opacity = "";
      }
      drop.wake();
      await wait(650);
      if (mine !== turn) return;
      lit = 1;
      views.tint.t = 1;
      lane.forEach((s, i) => jump(s, apart(i)));
      jump(fan, 0);
      front.fill(views.box[1]);
      stop = gone.map((p) => p.box[1]);
      drop.wake();
      for (const p of gone) {
        await wait(p === gone[0] ? 110 : 109);
        if (mine !== turn) return;
        // It catches its ray: a bump, and it takes the colour.
        p.h.d = 90;
        p.w.d = 160;
        p.tint.t = 1.25;
        drop.wake();
      }
    }
    async function byard() {
      const mine = ++turn;
      press(1);
      tells.textContent = SAYS[1];
      if (!lit) {
        lit = 1;
        views.tint.t = 1;
        front.fill(views.box[1]);
        lane.forEach((s, i) => jump(s, apart(i)));
      }
      for (const [i, p] of gone.entries()) {
        // The layer runs together into a bead around its ray, and lets it go.
        p.el.style.opacity = 0;
        p.x.t = apart(i) - p.box[0];
        p.w.t = 13 - p.box[2];
        p.h.t = 13 - p.box[3];
        p.tint.t = 2;
        drop.wake();
        await wait(95);
        if (mine !== turn) return;
      }
      await wait(240);
      for (const [i, p] of gone.entries()) {
        if (mine !== turn) return;
        stop[i] = 1e4;
        lane[i].t = together(i);
        p.here.t = 0;
        p.w.t = -p.box[2];
        p.h.t = -p.box[3];
        drop.wake();
        await wait(70);
      }
      if (mine !== turn) return;
      const pitch = gone[0].box[1] - views.box[1];
      keep.forEach((p, i) => { p.y.t = pitch * (i ? -4 : 1); });
      drop.melt.t = 0.42;
      drop.wake();
      await wait(330);
      if (mine !== turn) return;
      rust.tint.t = 1;
      await wait(120);
      if (mine !== turn) return;
      gpu.tint.t = 1.2;
      fan.t = 1;
      // Past the end there is nothing left to draw.
      stop = stop.map(() => drop.tall);
      front.forEach((y, i) => { if (y > drop.tall) front[i] = drop.tall; });
      drop.wake();
    }
    others.addEventListener("click", other);
    ours.addEventListener("click", byard);
    once(figure, 0.55, async () => {
      if (calm.matches) { byard(); return; }
      other();
      const mine = turn;
      await wait(3600);
      if (mine === turn) byard();
    });
  }

  function line(drop, kit) {
    const box = document.getElementById("line"), more = document.getElementById("more");
    const at = (s) => box.querySelector(s);
    const stage = { evaluator: at(".evaluator"), atlas: at(".atlas"), relay: at(".relay"), encoder: at(".encoder"), gpu: at(".gpu") };
    const [state, pixels] = box.querySelectorAll("[data-count]"), glyphs = at("[data-glyphs]"), text = at(".w-text");
    const HUE = { evaluator: 4, atlas: 0, relay: 1, encoder: 2, gpu: 3 };
    let count = 3, asked = 0, thinking = false, drawing = false, next = null;

    // Where something is on the canvas, from the layout.
    const place = (el) => {
      let x = 0, y = 0;
      for (let e = el; e && e !== box; e = e.offsetParent) { x += e.offsetLeft; y += e.offsetTop; }
      return [44 + x + el.offsetWidth / 2, 44 + y + el.offsetHeight / 2, el.offsetWidth / 2, el.offsetHeight / 2];
    };
    // A lens: a free drop that is a bead on the way and as large as what it works on.
    const lenses = [];
    if (drop) {
      const { spring, LAB } = kit;
      for (let i = 0; i < 4; i++) {
        lenses.push({
          x: spring(0, 170, 0.78), y: spring(0, 170, 0.78), w: spring(9, 210, 0.62), h: spring(9, 210, 0.62),
          here: spring(0, 300, 1, 0.002), tint: spring(1.7, 200, 1, 0.002), hue: LAB[0].map((v) => spring(v, 120, 1, 0.0005)),
          round: 22, busy: false,
        });
      }
      drop.springs.push(...lenses.flatMap((l) => [l.x, l.y, l.w, l.h, l.here, l.tint, ...l.hue]));
      drop.over.push((d) => {
        const some = lenses.filter((l) => l.here.v > 0.01);
        if (some.length) d.field(some, { full: 0.55, alive: 0.55 });
      });
    }
    function go(lens, el, name, size) {
      if (!lens) return;
      const [x, y, w, h] = place(el);
      lens.x.t = x;
      lens.y.t = y;
      lens.w.t = size || w;
      lens.h.t = size || h;
      lens.hue.forEach((s, i) => { s.t = kit.LAB[HUE[name]][i]; });
      drop.wake();
    }
    const on = (name, yes) => stage[name].classList.toggle("on", yes);

    async function think() {
      if (thinking) return;
      thinking = true;
      while (asked) {
        const lens = lenses.find((l) => !l.busy);
        if (lens) {
          // It starts under the finger.
          lens.busy = true;
          const [x, y] = place(more);
          kit.jump(lens.x, x);
          kit.jump(lens.y, y);
          kit.jump(lens.w, 4);
          kit.jump(lens.h, 4);
          lens.hue.forEach((s, i) => kit.jump(s, kit.LAB[HUE.gpu][i]));
          lens.here.t = 1;
        }
        go(lens, at(".w-button"), "atlas", 20);
        await wait(430);
        stage.atlas.classList.add("hit");
        await wait(260);
        go(lens, stage.evaluator.querySelector(".cell"), "evaluator");
        await wait(170);
        stage.atlas.classList.remove("hit");
        // Every press so far lands in the same frame.
        count += asked;
        asked = 0;
        const n = count;
        on("evaluator", true);
        state.textContent = n;
        await wait(720);
        go(lens, stage.atlas.querySelector(".cell"), "atlas");
        await wait(150);
        on("evaluator", false);
        on("atlas", true);
        text.style.width = `${54 + (String(n).length - 1) * 11}px`;
        await wait(720);
        on("atlas", false);
        draw({ lens, n });
        await wait(260);
      }
      thinking = false;
    }
    // The Relay has room for one finished frame: a newer one takes its place.
    async function draw(frame) {
      if (next && next.lens) { next.lens.here.t = 0; next.lens.busy = false; }
      next = frame;
      const [a, b] = drop ? drop.panes.slice(1, 3) : [];
      go(frame.lens, stage.relay.querySelector(".swap"), "relay", 15);
      if (drawing) return;
      drawing = true;
      while (next) {
        await wait(200);
        on("relay", true);
        if (drop) {
          drop.melt.t = 2;
          drop.wake();
          await wait(200);
          // The two buffers trade places, one around each side.
          const swapped = a.y.t || a.x.t, dx = b.box[0] - a.box[0], dy = b.box[1] - a.box[1];
          a.x.t = swapped ? 0 : dx;
          a.y.t = swapped ? 0 : dy;
          b.x.t = swapped ? 0 : -dx;
          b.y.t = swapped ? 0 : -dy;
          const push = calm.matches ? 0 : 420;
          a[dy ? "x" : "y"].d = push;
          b[dy ? "x" : "y"].d = -push;
          drop.wake();
        }
        await wait(260);
        const { lens, n } = next;
        next = null;
        go(lens, stage.encoder.querySelector(".cell"), "encoder");
        await wait(140);
        if (drop) { drop.melt.t = 0; drop.wake(); }
        on("relay", false);
        on("encoder", true);
        glyphs.textContent = `${n} taps+`.replace(" ", "").length;
        await wait(720);
        go(lens, stage.gpu.querySelector(".picture"), "gpu");
        if (lens) { lens.w.t += 9; lens.h.t += 9; }
        await wait(190);
        on("encoder", false);
        on("gpu", true);
        pixels.textContent = n;
        await wait(620);
        on("gpu", false);
        if (lens) { lens.here.t = 0; drop.wake(); await wait(260); lens.busy = false; }
      }
      drawing = false;
    }
    const press = () => { asked++; think(); };
    more.addEventListener("click", press);
    once(box, 0.6, () => { if (!calm.matches) setTimeout(() => { if (!thinking && count === 3) press(); }, 700); });
  }

  let told = false;
  function tell() {
    if (told) return;
    told = true;
    const { drops } = window.glass;
    layers(drops.find((d) => d.el.closest(".layers")), window.glass);
    const found = drops.find((d) => d.el.id === "line");
    // The panes in the order of the page: a thread, two buffers, a thread.
    line(found, window.glass);
  }
  if (window.glass) tell();
  else {
    addEventListener("glass", tell, { once: true });
    // Without WebGL 2 the counter still counts.
    addEventListener("load", () => setTimeout(() => { if (!told && !document.documentElement.classList.contains("glassy")) { told = true; line(null, null); } }, 1500));
  }
})();

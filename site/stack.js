// Two drawings on the home page.
//
// The cut: the layers under an app. Other stacks put a browser engine, a
// JavaScript runtime, a virtual machine, a garbage collector or a bridge
// between the interface and the GPU. They are drawn, go dashed (not here) and
// leave, and the views come down onto Rust and the GPU.
//
// The lanes: three of Byard's threads over time. A tap is a short block on the
// logic thread and one frame. A fetch runs on the thread pool while the render
// thread keeps drawing the spinner. With nothing to do, nothing is drawn.
//
// Both read their colours from their canvas's CSS, so they follow the theme.
// They move in steps, like a plotter, hold still when the system asks for less
// motion, and stop while off screen or in a hidden tab.

(() => {
  const still = matchMedia("(prefers-reduced-motion: reduce)");

  const clamp = (x) => (x < 0 ? 0 : x > 1 ? 1 : x);
  const ease = (x) => (1 - Math.cos(Math.PI * clamp(x))) / 2;
  const steps = (x, n) => Math.floor(clamp(x) * n) / n;
  const plot = (x, n) => steps(ease(x), n);

  function rgb(s) {
    const m = s.match(/[\d.]+/g) || [0, 0, 0];
    return m.slice(0, 3).map(Number);
  }
  function mix(a, b, k) {
    const A = rgb(a), B = rgb(b);
    k = clamp(k);
    return `rgb(${A.map((v, i) => Math.round(v + (B[i] - v) * k)).join(",")})`;
  }
  function alpha(c, a) {
    const [r, g, b] = rgb(c);
    return `rgba(${r},${g},${b},${a})`;
  }

  function colours(canvas) {
    const s = getComputedStyle(canvas);
    return {
      ink: s.color,
      panel: s.backgroundColor,
      signal: s.borderTopColor,
      line: s.outlineColor,
      muted: s.caretColor,
      ground: s.columnRuleColor,
    };
  }

  function glow(ctx, x, y, r, a) {
    const g = ctx.createRadialGradient(x, y, 0, x, y, r * 5);
    g.addColorStop(0, `rgba(255,140,70,${0.5 * a})`);
    g.addColorStop(1, "rgba(255,106,43,0)");
    ctx.fillStyle = g;
    ctx.beginPath();
    ctx.arc(x, y, r * 5, 0, Math.PI * 2);
    ctx.fill();
    ctx.fillStyle = `rgba(255,220,180,${a})`;
    ctx.beginPath();
    ctx.arc(x, y, r, 0, Math.PI * 2);
    ctx.fill();
  }

  // The first p (0 to 1) of a box's outline, from its top left corner round.
  function outline(ctx, x, y, w, h, p) {
    let left = p * 2 * (w + h);
    const sides = [[x, y, x + w, y], [x + w, y, x + w, y + h], [x + w, y + h, x, y + h], [x, y + h, x, y]];
    ctx.beginPath();
    ctx.moveTo(x, y);
    for (const [ax, ay, bx, by] of sides) {
      if (left <= 0) break;
      const len = Math.hypot(bx - ax, by - ay), k = Math.min(1, left / len);
      ctx.lineTo(ax + (bx - ax) * k, ay + (by - ay) * k);
      left -= len;
    }
    ctx.stroke();
  }

  // Sizes a drawing to its canvas and runs it only while it can be seen.
  function mount(canvas, drawing) {
    const ctx = canvas.getContext("2d");
    let frame = 0, last = 0, visible = false;
    const box = { w: 0, h: 0, c: colours(canvas) };

    function size() {
      const r = canvas.getBoundingClientRect(), ratio = Math.min(devicePixelRatio || 1, 2);
      box.w = r.width;
      box.h = r.height;
      canvas.width = Math.round(box.w * ratio);
      canvas.height = Math.round(box.h * ratio);
      ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
    }
    function paint() { drawing.draw(ctx, box); }
    function settle() {
      drawing.reset(box);
      for (let t = 0; t < drawing.still; t += 1 / 30) drawing.step(1 / 30, box);
      paint();
    }
    function step(now) {
      frame = 0;
      drawing.step(last ? Math.min((now - last) / 1000, 0.05) : 0, box);
      last = now;
      paint();
      run();
    }
    function run() {
      if (frame || !visible || document.hidden || still.matches) return;
      frame = requestAnimationFrame(step);
    }
    function stop() {
      if (frame) cancelAnimationFrame(frame);
      frame = 0;
      last = 0;
    }
    function restart() {
      stop();
      size();
      box.c = colours(canvas);
      if (still.matches) settle(); else { drawing.reset(box); run(); }
    }
    const recolour = () => { box.c = colours(canvas); paint(); };

    size();
    drawing.reset(box);

    new ResizeObserver(restart).observe(canvas);
    new IntersectionObserver(([e]) => {
      visible = e.isIntersecting;
      visible ? run() : stop();
    }).observe(canvas);
    document.addEventListener("visibilitychange", () => (document.hidden ? stop() : run()));
    still.addEventListener("change", restart);
    matchMedia("(prefers-color-scheme: dark)").addEventListener("change", recolour);
    new MutationObserver(recolour).observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });

    return {
      // After a change from outside: draw it, and when motion is off, let it play out first.
      nudge(seconds) {
        if (still.matches) {
          for (let t = 0; t < seconds; t += 1 / 30) drawing.step(1 / 30, box);
          paint();
        }
      },
    };
  }

  // The cut.
  const cut = document.querySelector(".cut canvas");
  if (cut && cut.getContext) {
    const LAYERS = [
      { name: "your views · .byd", keep: 0 },
      { name: "browser engine" },
      { name: "JavaScript runtime" },
      { name: "virtual machine" },
      { name: "garbage collector" },
      { name: "bridge · serializer" },
      { name: "your logic · Rust", keep: 1 },
      { name: "GPU", keep: 2 },
    ];
    const LOOP = 11.6, DRAW = 0.36;
    let t = 0, trail = [];

    const layout = ({ w, h }) => {
      const narrow = w < 520;
      const sh = Math.max(22, Math.min(40, h * 0.072)), gap = Math.max(6, h * 0.018);
      const sw = narrow ? w * 0.56 : Math.min(w * 0.6, 460);
      const x0 = narrow ? 8 : Math.max(16, (w - sw) / 2 - w * 0.06);
      const y0 = (h - (LAYERS.length * sh + (LAYERS.length - 1) * gap)) / 2;
      const f0 = (h - (3 * sh + 2 * gap)) / 2;
      return { sh, gap, sw, x0, y0, f0, w, h };
    };
    const top = (i, g) => {
      const from = g.y0 + i * (g.sh + g.gap), k = LAYERS[i].keep;
      if (k === undefined) return from;
      return from + (g.f0 + k * (g.sh + g.gap) - from) * plot((t - 6.5) / 1.2, 9);
    };
    // The firefly comes in from the top left, lands on the views and drops through Rust to the GPU.
    const fly = (g) => {
      const s = (t - 8.1) / 1.9;
      if (s < 0 || s > 1) return null;
      const x = g.x0 + g.sw * 0.72, from = g.f0 - 2, to = g.f0 + 2 * (g.sh + g.gap) + g.sh / 2;
      if (s < 0.45) {
        const k = ease(s / 0.45), sx = g.x0 - 30, sy = g.f0 - g.h * 0.2;
        return [sx + (x - sx) * k, sy + (from - sy) * k - Math.sin(k * Math.PI) * 24];
      }
      const k = ease((s - 0.45) / 0.55);
      return [x + Math.sin(k * 6) * 3, from + (to - from) * k];
    };

    mount(cut, {
      still: 11.2,
      reset() { t = 0; trail = []; },
      step(dt, box) {
        t += dt;
        if (t > LOOP) { t = 0; trail = []; }
        const p = fly(layout(box));
        if (p) trail.push({ x: p[0], y: p[1], t });
        while (trail.length && t - trail[0].t > 1.6) trail.shift();
      },
      draw(ctx, box) {
        const { ink, signal, muted, ground } = box.c, g = layout(box);
        ctx.clearRect(0, 0, g.w, g.h);
        const size = Math.max(11, Math.min(14, g.sh * 0.38));
        ctx.font = `400 ${size}px "Space Mono", monospace`;
        ctx.textBaseline = "middle";

        LAYERS.forEach((layer, i) => {
          const start = 0.3 + i * DRAW, p = steps((t - start) / DRAW, 10);
          if (p <= 0) return;
          const kept = layer.keep !== undefined, gone = !kept && t > 3.6 + (i - 1) * 0.22;
          let x = g.x0, a = 1;
          if (!kept) {
            const out = plot((t - 5 - (i - 1) * 0.12) / 0.9, 8);
            x += (i % 2 ? -1 : 1) * out * g.w * 0.7;
            a = 1 - out;
            if (a <= 0) return;
          }
          const y = top(i, g), dry = clamp((t - start - DRAW) / 0.8);
          ctx.globalAlpha = a;
          if (p >= 1 && layer.keep === 2) {
            const lit = clamp((t - 9.9) / 0.15) * (1 - clamp((t - 10.1) / 0.9));
            ctx.fillStyle = mix(ink, signal, lit);
            ctx.fillRect(x, y, g.sw, g.sh);
          } else if (p >= 1 && kept) {
            ctx.fillStyle = layer.keep === 0 ? alpha(signal, 0.14) : alpha(ink, 0.06);
            ctx.fillRect(x, y, g.sw, g.sh);
          }
          ctx.lineWidth = 1.5;
          ctx.setLineDash(gone ? [5, 5] : []);
          ctx.strokeStyle = gone ? muted : mix(signal, ink, dry);
          outline(ctx, x + 0.75, y + 0.75, g.sw - 1.5, g.sh - 1.5, p);
          ctx.setLineDash([]);
          if (p >= 1) {
            const shown = Math.floor(clamp((t - start - DRAW) / 0.5) * layer.name.length);
            ctx.fillStyle = layer.keep === 2 ? ground : gone ? muted : layer.keep === 0 ? signal : ink;
            ctx.fillText(layer.name.slice(0, shown), x + 14, y + g.sh / 2 + 1);
            if (gone && g.sw > 330) {
              ctx.textAlign = "right";
              ctx.fillText("not here", x + g.sw - 14, y + g.sh / 2 + 1);
              ctx.textAlign = "left";
            }
          }
          ctx.globalAlpha = 1;
        });

        // A dimension line beside the stack: between the views and the GPU, only Rust.
        const c = clamp((t - 7.7) / 0.5);
        if (c > 0) {
          const from = g.f0 + g.sh, to = g.f0 + 2 * (g.sh + g.gap), x = g.x0 + g.sw + 22;
          ctx.strokeStyle = mix(signal, ink, clamp((t - 8.2) / 0.8));
          ctx.lineWidth = 1.5;
          ctx.beginPath();
          ctx.moveTo(x - 6, from); ctx.lineTo(x + 6, from);
          ctx.moveTo(x, from); ctx.lineTo(x, from + (to - from) * steps(c, 6));
          if (c >= 1) { ctx.moveTo(x - 6, to); ctx.lineTo(x + 6, to); }
          ctx.stroke();
          if (c >= 1) {
            const label = "only Rust", lw = ctx.measureText(label).width;
            ctx.fillStyle = ink;
            ctx.fillText(label, Math.min(x + 12, g.w - lw - 6), (from + to) / 2);
          }
        }

        ctx.lineCap = "round";
        ctx.lineWidth = 2;
        for (let i = 1; i < trail.length; i++) {
          const a = trail[i - 1], b = trail[i], age = t - b.t;
          if (age < 0 || age > 1.4) continue;
          ctx.strokeStyle = alpha(signal, 0.55 * (1 - age / 1.4));
          ctx.beginPath(); ctx.moveTo(a.x, a.y); ctx.lineTo(b.x, b.y); ctx.stroke();
        }
        const f = fly(g);
        if (f) glow(ctx, f[0], f[1], 2.6, 0.7 + 0.3 * Math.sin(t * 14));
      },
    });
  }

  // The lanes.
  const lanes = document.querySelector(".lanes canvas");
  if (lanes && lanes.getContext) {
    const SPAN = 6, FETCH = 1.7;
    const PLAN = [[0.7, "tap"], [1.4, "tap"], [2.4, "fetch"], [5.2, "tap"], [8.6, null]];
    let now, count, fetching, weather, blocks, frames, later, auto, autoAt, next, owed;

    const frame = () => frames.push(now);
    function act(kind) {
      if (kind === "tap") {
        count++;
        blocks.push({ lane: 0, a: now, b: now + 0.07, label: "count++" });
        later.push([now + 0.04, frame]);
      } else if (kind === "fetch" && !fetching) {
        fetching = true;
        weather = "";
        const end = now + FETCH;
        blocks.push({ lane: 0, a: now, b: now + 0.05, label: "call" });
        blocks.push({ lane: 1, a: now + 0.04, b: end, label: "HTTP" });
        later.push([end, () => {
          fetching = false;
          weather = "Lisbon 18°";
          blocks.push({ lane: 0, a: now, b: now + 0.07, label: "ok" });
          frame();
        }]);
      }
    }

    const mounted = mount(lanes, {
      still: 4.9,
      reset() {
        now = 0; count = 0; fetching = false; weather = ""; blocks = []; frames = []; later = [];
        auto = true; autoAt = 0; next = 0; owed = 0;
      },
      step(dt) {
        now += dt;
        if (auto) {
          autoAt += dt;
          while (next < PLAN.length && autoAt >= PLAN[next][0]) {
            if (PLAN[next][1]) act(PLAN[next][1]);
            next++;
          }
          if (next >= PLAN.length) { next = 0; autoAt = 0; }
        }
        later = later.filter(([at, run]) => (now >= at ? (run(), false) : true));
        // While the spinner turns, the render thread draws every frame.
        if (fetching) {
          owed += dt;
          while (owed >= 1 / 60) { owed -= 1 / 60; frame(); }
        }
        const gone = now - SPAN - 1;
        blocks = blocks.filter((b) => b.b > gone);
        frames = frames.filter((f) => f > gone);
      },
      draw(ctx, { w, h, c }) {
        const { ink, panel, signal, line, muted, ground } = c;
        ctx.fillStyle = panel;
        ctx.fillRect(0, 0, w, h);
        ctx.textBaseline = "middle";
        const narrow = w < 560;

        // The window.
        const ww = narrow ? w - 32 : Math.min(w * 0.28, 240), wh = narrow ? Math.min(h * 0.3, 132) : Math.min(h * 0.72, 220);
        const wx = 16, wy = narrow ? 16 : (h - wh) / 2;
        ctx.fillStyle = ground;
        ctx.fillRect(wx, wy, ww, wh);
        ctx.strokeStyle = ink;
        ctx.lineWidth = 1.5;
        ctx.strokeRect(wx + 0.75, wy + 0.75, ww - 1.5, wh - 1.5);
        ctx.beginPath(); ctx.moveTo(wx, wy + 22); ctx.lineTo(wx + ww, wy + 22); ctx.stroke();
        ctx.fillStyle = muted;
        ctx.font = '400 12px "Space Mono", monospace';
        ctx.fillText("main.byd", wx + 10, wy + 11);
        ctx.fillStyle = ink;
        ctx.font = `500 ${narrow ? 20 : 24}px "Space Grotesk", sans-serif`;
        ctx.fillText(`${count} taps`, wx + 14, wy + (narrow ? 50 : wh * 0.38));
        const sy = wy + (narrow ? wh - 26 : wh * 0.7);
        ctx.font = '400 12px "Space Mono", monospace';
        if (fetching) {
          const a = now * 6;
          ctx.strokeStyle = signal;
          ctx.lineWidth = 2;
          ctx.beginPath(); ctx.arc(wx + 22, sy, 8, a, a + 4.2); ctx.stroke();
          ctx.fillStyle = muted;
          ctx.fillText("fetching", wx + 38, sy);
        } else {
          ctx.fillStyle = weather ? ink : muted;
          ctx.fillText(weather || "no weather yet", wx + 14, sy);
        }

        // The lanes, with now at the right edge.
        const lx = narrow ? 16 : wx + ww + 32, lw = w - lx - 16;
        const ly = narrow ? wy + wh + 24 : 24, lh = (h - ly - 36) / 3;
        const x = (at) => lx + lw - ((now - at) / SPAN) * lw;
        ["logic thread", "thread pool", "render thread"].forEach((name, i) => {
          const y = ly + i * lh;
          ctx.strokeStyle = line;
          ctx.lineWidth = 1;
          ctx.beginPath(); ctx.moveTo(lx, y + lh - 0.5); ctx.lineTo(lx + lw, y + lh - 0.5); ctx.stroke();
          ctx.fillStyle = muted;
          ctx.font = '400 12px "Space Mono", monospace';
          ctx.fillText(name, lx, y + 12);
        });
        ctx.save();
        ctx.beginPath(); ctx.rect(lx, ly, lw, lh * 3); ctx.clip();
        for (const b of blocks) {
          const y = ly + b.lane * lh + lh * 0.42, bh = lh * 0.4;
          const x0 = x(b.a), x1 = Math.max(x(Math.min(b.b, now)), x0 + 3);
          ctx.fillStyle = now < b.b ? signal : ink;
          ctx.fillRect(x0, y, x1 - x0, bh);
          ctx.font = '400 11px "Space Mono", monospace';
          if (x1 - x0 > 44) {
            ctx.fillStyle = ground;
            ctx.fillText(b.label, x0 + 6, y + bh / 2);
          } else {
            ctx.fillStyle = muted;
            ctx.fillText(b.label, x0, y - 8);
          }
        }
        const fy = ly + 2 * lh + lh * 0.42, fh = lh * 0.4;
        for (const f of frames) {
          ctx.fillStyle = now - f < 0.25 ? signal : ink;
          ctx.fillRect(x(f), fy, 1.5, fh);
        }
        ctx.restore();
        ctx.strokeStyle = ink;
        ctx.lineWidth = 1.5;
        ctx.beginPath(); ctx.moveTo(lx + lw - 0.75, ly); ctx.lineTo(lx + lw - 0.75, ly + lh * 3); ctx.stroke();
        ctx.fillStyle = muted;
        ctx.font = '400 12px "Space Mono", monospace';
        const by = ly + lh * 3 + 14;
        ctx.textAlign = "right";
        ctx.fillText("now", lx + lw, by);
        ctx.textAlign = "left";
        const last = frames.length ? frames[frames.length - 1] : -Infinity;
        if (!fetching && now - last > 1.2) ctx.fillText("nothing moves, nothing is drawn", lx, by);
      },
    });

    for (const b of document.querySelectorAll("[data-lane]")) {
      b.addEventListener("click", () => {
        auto = false;
        act(b.dataset.lane);
        mounted.nudge(FETCH + 0.6);
      });
    }
  }
})();

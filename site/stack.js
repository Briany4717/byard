// The cut under the tagline: the layers under an app.
//
// Other stacks put a browser engine, a JavaScript runtime, a virtual machine, a
// garbage collector or a bridge between the interface and the GPU. Each layer
// is a plate. The firefly from the mark lands on your views and dives through
// the plates; each one it touches is struck out and falls away. The views come
// down onto Rust, the firefly runs through Rust into the GPU, and carries the
// light back up, where it draws the interface and settles on it. It flies like
// a beetle: the wing cases lift and the hind wings under them beat.
//
// It reads its colours from the canvas's CSS, so it follows the theme. The
// layers move in steps, like a plotter, and the firefly flies. It holds still
// when the system asks for less motion, and stops while off screen or in a
// hidden tab.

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
  }

  // The cut.
  const cut = document.querySelector(".cut canvas");
  if (cut && cut.getContext) {
    const TAU = Math.PI * 2;
    // The layers, top to bottom. The firefly touches the ones Byard does not
    // have, at the time given, and they leave.
    const LAYERS = [
      { name: "your views in byld", keep: 0 },
      { name: "browser engine", hit: 4.7 },
      { name: "JavaScript runtime", hit: 5.15 },
      { name: "virtual machine", hit: 5.6 },
      { name: "garbage collector", hit: 6.05 },
      { name: "bridge and serializer", hit: 6.5 },
      { name: "your logic in Rust", keep: 1 },
      { name: "GPU", keep: 2 },
    ];
    const LOOP = 16, DRAW = 0.32;
    const COLLAPSE = 7.1, RUN = [8.3, 9.2], GPU = 9.6, RISE = [9.75, 10.5], UI = 10.5, REST = 11.9;

    // The mark, in its own 256 unit box: two wings, the head and the light.
    const MARK = typeof Path2D === "function" && {
      left: new Path2D("M120.89 97.62Q119.25 136.67 96.88 169.75Q77.05 199.05 45.27 218.09Q41.93 220.09 39.17 217.34Q27.01 205.22 21.25 187.25Q14.27 165.49 19.99 144.03Q24.38 127.96 35.36 115.38Q45.75 103.47 60.38 96.50Q74.78 89.63 90.45 88.88Q104.68 88.19 117.55 92.69Q121.05 93.91 120.89 97.62Z"),
      right: new Path2D("M210.73 218.09Q178.95 199.05 159.12 169.75Q136.75 136.67 135.11 97.62Q134.95 93.91 138.45 92.69Q151.32 88.19 165.55 88.88Q181.22 89.63 195.62 96.50Q210.25 103.47 220.64 115.38Q231.62 127.96 236.00 144.00Q241.73 165.49 234.75 187.25Q228.99 205.22 216.83 217.34Q214.07 220.09 210.73 218.09Z"),
      head: new Path2D("M170.91 78.44Q152.80 74.10 129.73 85.15Q128.00 85.98 126.27 85.15Q103.20 74.10 85.09 78.44Q81.20 79.37 80.27 75.48Q80.13 74.91 80.16 74.32Q81.49 51.92 93.50 38.50Q106.47 24.00 128.00 24.00Q149.53 24.00 162.50 38.50Q174.51 51.92 175.84 74.32Q175.95 76.31 175.01 77.37Q174.08 78.43 172.08 78.55Q171.49 78.58 170.91 78.44Z"),
      light: new Path2D("M129.82 132.06Q133.95 141.02 141.28 154.84Q150.90 172.98 154.35 181.96Q160.00 196.69 160.00 210.00Q160.00 223.26 150.63 232.63Q141.26 242.00 128.00 242.00Q114.74 242.00 105.37 232.63Q96.00 223.26 96.00 210.00Q96.00 196.69 101.65 181.96Q105.10 172.98 114.72 154.84Q122.05 141.02 126.18 132.06Q126.60 131.15 127.27 130.91Q127.93 130.66 128.84 131.08Q129.51 131.39 129.82 132.06Z"),
    };
    // Where the mark turns, and where its light is, below that.
    const CX = 128, CY = 133, LIGHT = 77, FEET = 109;

    let t = 0, heading = 0, open = 1;

    // The layers are plates, seen a little from above: a front with the name on
    // it, a top and a right side. sh is a plate's thickness, oy and ox how far
    // its top reaches back, and pitch the step from one plate to the next.
    const layout = ({ w, h }) => {
      const narrow = w < 560;
      const sh = Math.max(18, Math.min(30, h * 0.056)), oy = sh * 0.55, ox = oy * 1.6;
      const pitch = sh + oy + 8, n = LAYERS.length;
      const sw = narrow ? (w - ox) * 0.72 : Math.min(w * 0.48, 400);
      const big = narrow ? Math.max(26, Math.min(36, w * 0.085)) : Math.max(28, Math.min(46, w * 0.052));
      const room = narrow ? 0 : 44 + big * 4.4;
      const x0 = Math.max(10, (w - (sw + ox + room)) / 2 - (narrow ? 10 : 0));
      const y0 = (h - (n * pitch - 8 - oy)) / 2 + oy * 0.8;
      const f0 = (h - (3 * pitch - 8 - oy)) / 2 + oy - (narrow ? big * 0.9 : 0);
      const size = Math.max(28, Math.min(52, sh * 1.7));
      return { sh, oy, ox, pitch, sw, x0, y0, f0, w, h, size, big, narrow };
    };
    // A plate's front top at time T: the three that stay come together after the others leave.
    const top = (i, g, T) => {
      const from = g.y0 + i * g.pitch, k = LAYERS[i].keep;
      if (k === undefined) return from;
      return from + (g.f0 + k * g.pitch - from) * plot((T - COLLAPSE) / 1.1, 9);
    };
    const mid = (i, g, T) => top(i, g, T) + g.sh / 2;

    // The flight: where the firefly is at each key, and whether it stops there.
    // "sit" keys are on top of the views, wings closed like the mark.
    const keys = (g, T) => {
      const perch = [g.x0 + g.sw * 0.8 + g.ox * 0.5, top(0, g, T) - g.oy * 0.5 - FEET * g.size / 256 + 1];
      const lane = g.x0 + g.sw * 0.6;
      const k = [
        [2.3, [g.w + 30, -40]],
        [3.0, [g.x0 + g.sw * 0.95, top(0, g, T) - g.h * 0.14]],
        [3.6, perch, "sit"],
        [4.3, perch, "sit"],
        [4.45, [perch[0], perch[1] - g.sh * 0.8]],
      ];
      LAYERS.forEach((l, i) => l.hit && k.push([l.hit, [g.x0 + g.sw * (i % 2 ? 0.28 : 0.7), mid(i, g, T)], "stop"]));
      k.push(
        [6.95, [g.x0 + g.size * 0.6, mid(6, g, T)], "stop"],
        [RUN[0], [g.x0 + g.size * 0.6, mid(6, g, T)], "stop"],
        [RUN[1], [g.x0 + g.sw - g.size * 0.6, mid(6, g, T)], "stop"],
        [GPU, [lane, mid(7, g, T)], "stop"],
        [RISE[0], [lane, mid(7, g, T)], "stop"],
        [RISE[1], [lane, top(0, g, T) - g.oy - g.size * 0.4], "stop"],
        [REST - 0.5, [lane + g.sw * 0.1, top(0, g, T) - g.oy - g.size * 0.8]],
        [REST, perch, "sit"],
        [LOOP + 1, perch, "sit"],
      );
      return k;
    };
    const at = (k, i) => k[Math.max(0, Math.min(k.length - 1, i))][1];
    // The firefly at time T: [x, y, sitting].
    function where(g, T) {
      const k = keys(g, T);
      if (T <= k[0][0]) return [k[0][1][0], k[0][1][1], false];
      let i = 0;
      while (i < k.length - 2 && T > k[i + 1][0]) i++;
      const a = k[i], b = k[i + 1];
      const sit = a[2] === "sit" && b[2] === "sit";
      if (sit) return [a[1][0], a[1][1], true];
      let u = clamp((T - a[0]) / (b[0] - a[0]));
      const sa = !!a[2], sb = !!b[2];
      u = sa && sb ? ease(u) : sa ? u * u : sb ? 1 - (1 - u) * (1 - u) : u;
      // A Catmull-Rom curve through the keys, so it turns instead of zigzagging.
      const p0 = sa ? a[1] : at(k, i - 1), p1 = a[1], p2 = b[1], p3 = sb ? b[1] : at(k, i + 2);
      const c = (j) => {
        const A = p0[j], B = p1[j], C = p2[j], D = p3[j];
        return 0.5 * (2 * B + (C - A) * u + (2 * A - 5 * B + 4 * C - D) * u * u + (3 * B - A - 3 * C + D) * u * u * u);
      };
      // And it never flies quite straight.
      return [c(0) + Math.sin(T * 6.1) * 2.2 + Math.sin(T * 11.3), c(1) + Math.cos(T * 7.7) * 1.8, false];
    }

    // How bright its light is.
    function light(T, sitting) {
      if (sitting) {
        const p = ((T - 3.6) % 2.2 + 2.2) % 2.2;
        return 0.3 + 0.7 * Math.max(0, Math.sin((p / 0.9) * Math.PI)) * (p < 0.9);
      }
      let b = 0.6 + 0.15 * Math.sin(T * 9);
      for (const l of LAYERS) if (l.hit && T > l.hit && T < l.hit + 0.3) b = 1;
      if (T > GPU - 0.05 && T < RISE[1] + 0.4) b = 1;
      return b;
    }

    // The hind wings, which the mark does not show: thin, clear, folded under
    // the wing cases when it sits. One points left from its hinge; the other is
    // its mirror.
    const HIND = typeof Path2D === "function" && {
      wing: new Path2D("M0 0C-30 -18 -88 -26 -116 -8C-126 0 -118 14 -102 18C-70 24 -30 16 0 6Z"),
      vein: new Path2D("M0 2L-108 2"),
    };

    // A firefly flies like a beetle: the wing cases (the mark's wings) lift and
    // spread, and the hind wings under them beat. open is 0 sitting, 1 flying.
    function firefly(ctx, x, y, angle, size, open, b, c) {
      const s = size / 256, beat = Math.sin(t * 34);
      ctx.save();
      ctx.translate(x, y);
      ctx.rotate(angle);
      ctx.scale(s, s);
      ctx.translate(-CX, -CY);
      if (!MARK) {
        ctx.fillStyle = c.signal;
        ctx.beginPath();
        ctx.arc(CX, CY + LIGHT, 30, 0, TAU);
        ctx.fill();
        ctx.restore();
        return;
      }
      if (open > 0.05 && HIND) {
        ctx.fillStyle = alpha(c.ink, 0.22 * open);
        ctx.strokeStyle = alpha(c.ink, 0.75 * open);
        ctx.lineWidth = 1 / s;
        for (const side of [1, -1]) {
          ctx.save();
          ctx.translate(CX - side * 4, 112);
          ctx.scale(side, 1);
          // From a little behind the side to well forward of it, and back.
          ctx.rotate(open * (0.25 + 0.6 * beat));
          ctx.fill(HIND.wing);
          ctx.stroke(HIND.wing);
          ctx.stroke(HIND.vein);
          ctx.restore();
        }
      }
      ctx.fillStyle = mix(c.signal, "rgb(255,222,186)", 0.55 * b);
      ctx.fill(MARK.light);
      ctx.fillStyle = c.ink;
      for (const [path, root, side] of [[MARK.left, 121, 1], [MARK.right, 135, -1]]) {
        ctx.save();
        ctx.translate(root, 95);
        ctx.rotate(side * open * (0.5 + 0.05 * beat));
        ctx.translate(-root, -95);
        ctx.fill(path);
        ctx.restore();
      }
      ctx.fill(MARK.head);
      ctx.restore();
    }

    // A button in Byard's shape: a box with a stem at each end.
    function button(ctx, x, y, w, h, p) {
      outline(ctx, x, y, w, h, p);
      if (p < 1) return;
      ctx.beginPath();
      ctx.moveTo(x - 4, y + h / 2); ctx.lineTo(x, y + h / 2);
      ctx.moveTo(x + w, y + h / 2); ctx.lineTo(x + w + 4, y + h / 2);
      ctx.moveTo(x + w / 2 - 4, y + h / 2); ctx.lineTo(x + w / 2 + 4, y + h / 2);
      ctx.moveTo(x + w / 2, y + h / 2 - 4); ctx.lineTo(x + w / 2, y + h / 2 + 4);
      ctx.stroke();
    }

    mount(cut, {
      still: 13,
      reset() { t = 0; heading = 0; open = 1; },
      step(dt, box) {
        t += dt;
        if (t > LOOP) { t = 0; heading = 0; open = 1; }
        const g = layout(box), [x, y, sitting] = where(g, t), [px, py] = where(g, t - 0.05);
        // It faces where it goes, and sits upright.
        let want = heading;
        if (sitting) want = 0;
        else if (Math.hypot(x - px, y - py) > 1) want = Math.atan2(x - px, py - y);
        else want = heading * 0.9;
        let d = want - heading;
        d = Math.atan2(Math.sin(d), Math.cos(d));
        heading += d * Math.min(1, dt * 9);
        heading = Math.atan2(Math.sin(heading), Math.cos(heading));
        // The wing cases open as it takes off and close as it lands.
        open += ((sitting ? 0 : 1) - open) * Math.min(1, dt * 7);
      },
      draw(ctx, box) {
        const c = box.c, { ink, signal, ground } = c, g = layout(box);
        ctx.clearRect(0, 0, g.w, g.h);
        ctx.globalAlpha = 1 - clamp((t - (LOOP - 0.7)) / 0.6);
        const fade = ctx.globalAlpha;
        const size = Math.max(12, Math.min(16, g.sh * 0.56));
        ctx.font = `500 ${size}px "Space Grotesk", sans-serif`;
        ctx.textBaseline = "middle";
        const dark = "rgb(16,17,20)";

        // Each plate's colours: front, top, side and its name. Light falls from
        // above, so a top is lighter than its front and a side darker.
        const white = "rgb(255,255,255)", shade = "rgb(0,0,0)", paper = "rgb(243,241,236)";
        const rust = mix(signal, dark, 0.48);
        const plate = (front, word) => [front, mix(front, white, 0.28), mix(front, shade, 0.22), word];
        const tone = (i) => {
          const k = LAYERS[i].keep;
          if (k === 0) return plate(signal, dark);
          if (k === 1) return plate(rust, paper);
          if (k === 2) return plate(ink, ground);
          return plate(mix(ground, ink, 0.1), ink);
        };

        // Bottom plate first, so each one's top sits over the one under it.
        for (let i = LAYERS.length - 1; i >= 0; i--) {
          const layer = LAYERS[i], start = 0.2 + (LAYERS.length - 1 - i) * DRAW, p = steps((t - start) / DRAW, 10);
          if (p <= 0) continue;
          const kept = layer.keep !== undefined, touched = !kept && t > layer.hit;
          let x = g.x0, y = top(i, g, t), a = 1;
          if (!kept) {
            const out = plot((t - layer.hit - 0.45) / 0.8, 8);
            x += (i % 2 ? -1 : 1) * out * g.w * 0.45;
            y += out * g.h * 0.2;
            a = 1 - out;
            if (a <= 0) continue;
          }
          let [front, face, side, word] = tone(i);
          if (touched) {
            const lit = 1 - clamp((t - layer.hit) / 0.6);
            front = mix(front, signal, 0.85 * lit);
            face = mix(face, signal, 0.6 * lit);
          }
          if (layer.keep === 2) {
            const lit = clamp((t - GPU) / 0.1) * (1 - clamp((t - GPU - 0.2) / 1.2));
            front = mix(front, signal, lit);
            face = mix(face, signal, lit * 0.8);
          }
          if (layer.keep === 0) {
            const lit = clamp((t - RISE[1] + 0.15) / 0.15) * (1 - clamp((t - RISE[1]) / 1.4));
            face = mix(face, "rgb(255,222,186)", lit);
          }
          ctx.globalAlpha = a * fade;
          ctx.save();
          ctx.beginPath();
          ctx.rect(x - 2, y - g.oy - 2, (g.sw + g.ox + 4) * p, g.sh + g.oy + 4);
          ctx.clip();
          ctx.fillStyle = face;
          ctx.beginPath();
          ctx.moveTo(x, y); ctx.lineTo(x + g.sw, y); ctx.lineTo(x + g.sw + g.ox, y - g.oy); ctx.lineTo(x + g.ox, y - g.oy);
          ctx.fill();
          ctx.fillStyle = side;
          ctx.beginPath();
          ctx.moveTo(x + g.sw, y); ctx.lineTo(x + g.sw + g.ox, y - g.oy); ctx.lineTo(x + g.sw + g.ox, y - g.oy + g.sh); ctx.lineTo(x + g.sw, y + g.sh);
          ctx.fill();
          ctx.fillStyle = front;
          ctx.fillRect(x, y, g.sw, g.sh);
          // The firefly's run lights Rust from end to end, and the light dries.
          if (layer.keep === 1 && t > RUN[0]) {
            const run = t < RUN[1] ? clamp((where(g, t)[0] - x) / g.sw) : 1;
            ctx.fillStyle = alpha(mix(signal, "rgb(255,222,186)", 0.3), 0.75 * (1 - clamp((t - RUN[1]) / 1.4)));
            ctx.fillRect(x, y, g.sw * run, g.sh);
          }
          ctx.restore();
          if (p >= 1) {
            const shown = Math.floor(clamp((t - start - DRAW) / 0.5) * layer.name.length);
            ctx.fillStyle = word;
            ctx.fillText(layer.name.slice(0, shown), x + 12, y + g.sh / 2 + 1);
            // Struck out where the firefly touched it.
            if (touched) {
              const lw = ctx.measureText(layer.name).width * steps((t - layer.hit) / 0.2, 5);
              ctx.strokeStyle = signal;
              ctx.lineWidth = 2;
              ctx.beginPath();
              ctx.moveTo(x + 10, y + g.sh / 2 + 1);
              ctx.lineTo(x + 14 + lw, y + g.sh / 2 + 1);
              ctx.stroke();
            }
          }
          ctx.globalAlpha = fade;
        }

        // Between the views and the GPU, only Rust: a bracket and the words, large.
        const cota = clamp((t - 8.7) / 0.5);
        if (cota > 0) {
          const from = top(0, g, t) + g.sh, to = top(7, g, t) - g.oy, x = g.x0 + g.sw + g.ox + (g.narrow ? 10 : 16);
          ctx.strokeStyle = ink;
          ctx.lineWidth = 2;
          ctx.beginPath();
          ctx.moveTo(x - 6, from); ctx.lineTo(x + 6, from);
          ctx.moveTo(x, from); ctx.lineTo(x, from + (to - from) * steps(cota, 6));
          if (cota >= 1) { ctx.moveTo(x - 6, to); ctx.lineTo(x + 6, to); }
          ctx.stroke();
          const words = [["only ", ink], ["Rust", signal]];
          const shown = Math.floor(clamp((t - 9.0) / 0.5) * 9);
          ctx.font = `500 ${g.big}px "Space Grotesk", sans-serif`;
          const full = ctx.measureText("only Rust").width;
          let wx = g.narrow ? g.x0 + (g.sw + g.ox - full) / 2 : x + 22;
          const wy = g.narrow ? top(7, g, t) + g.sh + g.big * 0.95 : (from + to) / 2;
          let left = shown;
          for (const [word, colour] of words) {
            const part = word.slice(0, Math.max(0, left));
            left -= word.length;
            ctx.fillStyle = colour;
            ctx.fillText(part, wx, wy);
            wx += ctx.measureText(word).width;
          }
          ctx.font = `500 ${size}px "Space Grotesk", sans-serif`;
        }

        // The frame on its way up: a line from the GPU to the views, drawn in steps, that goes.
        const up = steps((t - RISE[0]) / (RISE[1] - RISE[0]), 8);
        if (up > 0 && t < 12.6) {
          const x = g.x0 + g.sw * 0.6, from = top(7, g, t), to = top(0, g, t) + g.sh;
          ctx.globalAlpha = fade * (1 - clamp((t - 11.8) / 0.8));
          ctx.strokeStyle = signal;
          ctx.lineWidth = 2;
          ctx.beginPath();
          ctx.moveTo(x, from);
          ctx.lineTo(x, from + (to - from) * up);
          ctx.stroke();
          ctx.globalAlpha = fade;
        }

        // What it draws on the views: a line of text and a button.
        const ui = clamp((t - UI) / 0.8);
        if (ui > 0) {
          const y = top(0, g, t), h = g.sh, label = "3 taps", lw = ctx.measureText(label).width;
          const bw = Math.round(h * 1.1), bh = Math.round(h * 0.6), right = g.x0 + g.sw - 12;
          const bx = right - bw, tx = bx - 12 - lw, nameEnd = g.x0 + 12 + ctx.measureText(LAYERS[0].name).width;
          if (tx > nameEnd + 16) {
            ctx.fillStyle = dark;
            ctx.fillText(label.slice(0, Math.floor(clamp(ui / 0.5) * label.length)), tx, y + h / 2 + 1);
            ctx.strokeStyle = dark;
            ctx.lineWidth = 1.5;
            button(ctx, bx, y + (h - bh) / 2, bw, bh, steps((ui - 0.4) / 0.6, 6));
          }
        }

        if (t > 2.3) {
          const [x, y, sitting] = where(g, t);
          firefly(ctx, x, y, heading, g.size, open, light(t, sitting), c);
        }
        ctx.globalAlpha = 1;
      },
    });
  }
})();

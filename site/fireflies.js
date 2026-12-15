// Fireflies behind the hero: points of light that drift with a breeze, light up
// for a moment and go dark again, like the light in the mark. They take their
// colour from the canvas's CSS colour, so they follow the theme. When the
// system asks for less motion they hold still, and they stop drawing while the
// hero is off screen or the tab is hidden.

(() => {
  const canvas = document.querySelector(".fireflies");
  if (!canvas || !canvas.getContext) return;
  const ctx = canvas.getContext("2d");
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  const TAU = Math.PI * 2;

  let width = 0, height = 0, flies = [], colour = "", frame = 0, visible = true, last = 0;

  const random = (min, max) => min + Math.random() * (max - min);

  function fly() {
    return {
      x: random(0, width),
      y: random(0, height),
      r: random(1.2, 2.6),
      // Each one drifts on its own slow waves, so no two move alike.
      drift: random(6, 16),
      sway: random(8, 22),
      fx: random(0.05, 0.18),
      fy: random(0.07, 0.22),
      px: random(0, TAU),
      py: random(0, TAU),
      // A blink: dark most of the time, then a short glow and back.
      blink: random(2.5, 6),
      phase: random(0, 1),
    };
  }

  function size() {
    const box = canvas.getBoundingClientRect();
    const ratio = Math.min(devicePixelRatio || 1, 2);
    width = box.width;
    height = box.height;
    canvas.width = Math.round(width * ratio);
    canvas.height = Math.round(height * ratio);
    ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
    const count = Math.max(14, Math.min(48, Math.round((width * height) / 22000)));
    while (flies.length < count) flies.push(fly());
    flies.length = count;
    for (const f of flies) {
      f.x = Math.min(f.x, width);
      f.y = Math.min(f.y, height);
    }
  }

  function readColour() {
    colour = getComputedStyle(canvas).color;
  }

  function light(f, t) {
    const p = ((t / f.blink + f.phase) % 1 + 1) % 1;
    // Lit for about a third of each cycle, rising and falling smoothly.
    if (p > 0.34) return 0.12;
    return 0.12 + 0.88 * Math.sin((p / 0.34) * Math.PI);
  }

  function draw(t) {
    ctx.clearRect(0, 0, width, height);
    ctx.fillStyle = colour;
    for (const f of flies) {
      ctx.globalAlpha = light(f, t);
      ctx.beginPath();
      ctx.arc(f.x, f.y, f.r, 0, TAU);
      ctx.fill();
    }
    ctx.globalAlpha = 1;
  }

  function step(now) {
    frame = 0;
    const t = now / 1000;
    const dt = last ? Math.min(t - last, 0.05) : 0;
    last = t;
    for (const f of flies) {
      // The breeze carries them to the right; their own waves lift and turn them.
      f.x += (f.drift + Math.sin(t * f.fx * TAU + f.px) * f.sway) * dt;
      f.y += Math.cos(t * f.fy * TAU + f.py) * f.sway * 0.6 * dt;
      if (f.x > width + 8) { f.x = -8; f.y = random(0, height); }
      if (f.x < -8) f.x = width + 8;
      if (f.y > height + 8) f.y = -8;
      if (f.y < -8) f.y = height + 8;
    }
    draw(t);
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

  function redraw() {
    size();
    readColour();
    if (still.matches) { stop(); draw(1.5); } else run();
  }

  new ResizeObserver(redraw).observe(canvas);
  new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    visible ? run() : stop();
  }).observe(canvas);
  document.addEventListener("visibilitychange", () => (document.hidden ? stop() : run()));
  still.addEventListener("change", redraw);
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => { readColour(); if (still.matches) draw(1.5); });
  new MutationObserver(() => { readColour(); if (still.matches) draw(1.5); })
    .observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
})();

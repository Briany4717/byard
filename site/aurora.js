// Aurora, alive: the mark in the hero.
//
// Five lobes with a light in each. It rests until it comes into view, does one
// lap through its other forms and comes home; a press moves it to the next one,
// and it leans toward the pointer. Two halves share one distance field, so when
// they part and meet again they fuse like liquid.
//
// The name beside it is glass: its edges catch the light of the mark, on the
// side that faces it and, fainter, on the far side where glass gathers it.
//
// It is made to cost nothing at rest and little in motion:
//   - it draws only while a spring moves, so a still mark runs no frames;
//   - its canvas covers the name and the mark, not the page, and
//     the relief of the letters is worked out once per size;
//   - if frames come late it lowers its own resolution before anything drops.
//
// The still SVG under the canvas is what shows first, and what stays without
// WebGL 2.

(() => {
  "use strict";
  const host = document.querySelector(".aurora");
  const canvas = host && host.parentElement.querySelector("canvas");
  const gl = canvas && canvas.getContext("webgl2", {
    alpha: true, premultipliedAlpha: true, antialias: false, depth: false, stencil: false,
  });
  if (!gl) return;

  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  const root = document.documentElement;

  // The canvas in marks, and where the mark's middle falls in it, from the top
  // left. They follow from the boxes of .aurora and the canvas in style.css, in
  // the name's em: a mark is 0.96, the canvas 4.4 by 2.23 from (-0.05, -0.57).
  const MARK = 0.96, WIDE = 4.4, TALL = 2.23, LEFT = -0.05, TOP = -0.57;
  const ROOM = [WIDE / MARK, TALL / MARK];
  const HOME = [(2.76 + MARK / 2 - LEFT) / WIDE, (0.06 + MARK / 2 - TOP) / TALL];
  // How far the relief is blurred, in ems.
  const SOFT = 0.0065, WIDER = 0.026;
  const EM_UNITS = 196; // the name's em in its outline's units

  // Corner fractions (top left, top right, bottom right, bottom left), then
  // lobes and how deep they are. `size` and `gap` are in marks: a gap of 0 puts
  // both halves in one place. `fuse` is how far the halves reach for each other.
  const FORMS = [
    { r: [1, 1, 1, 1], n: 5, a: 0.1, size: 0.94, gap: 0, fuse: 0.1 },
    { r: null, n: 0, a: 0, size: 0.5, gap: 0.25, fuse: 0.1 },
    { r: [1, 1, 1, 1], n: 0, a: 0, size: 0.5, gap: 0.2, fuse: 0.4 },
    { r: [1, 1, 1, 1], n: 4, a: 0.13, size: 0.9, gap: 0, fuse: 0.1 },
    { r: [0.56, 0.56, 0.56, 0.56], n: 0, a: 0, size: 0.5, gap: 0.235, fuse: 0.1 },
    { r: [1, 1, 1, 1], n: 9, a: 0.055, size: 0.84, gap: 0, fuse: 0.1 },
  ];
  const HALF = [[1, 0.1, 1, 1], [1, 1, 1, 0.1]]; // two drops, tip to tip

  const LIGHT = [0x0a84ff, 0x00e36f, 0xffb800, 0xff2f4e, 0x8b2eff];
  const HALO = {
    dark: [0x0050ff, 0x00c26a, 0xff8a00, 0xff0f4b, 0x6a00ff],
    light: [0x7cc4ff, 0x7be3b0, 0xffd07a, 0xff9c8a, 0xc0a8ff],
  };

  const VERTEX = `#version 300 es
void main(){vec2 p=vec2((gl_VertexID<<1)&2,gl_VertexID&2);gl_Position=vec4(p*2.-1.,0.,1.);}`;

  // Distances are in marks, with the origin in the middle of the mark.
  const HEAD = `#version 300 es
precision highp float;
out vec4 o;
uniform vec2 res,room,home;
uniform float px,dark,fuse,phase,around,glow,len;
uniform vec4 body[2],corner[2],lobe; // body: centre, half size, stick; lobe: n, depth, n, depth
uniform vec2 turn,mid;               // the turn of the lobes, the middle of the light
uniform vec3 lab[5],labh[5];         // the lights and their halos, in OKLab
uniform sampler2D name,relief;
uniform vec2 axis;
`;
  const SHAPE = `
vec3 rgb(vec3 c){
  vec3 l=mat3(1.,1.,1.,.3963,-.1056,-.0895,.2158,-.0639,-1.2915)*c; l=l*l*l;
  c=mat3(4.0767,-1.2684,-.0042,-3.3077,2.6098,-.7034,.2310,-.3413,1.7076)*l;
  return pow(clamp(c,0.,1.),vec3(1./2.2));}

float one(vec4 b,vec4 r4,vec2 p){
  p-=b.xy;
  float amp=(lobe.y+lobe.w)*b.z, h=max(b.z-amp,.004);
  r4=min(r4*b.z,vec4(h));
  float q=p.x>0.?(p.y>0.?r4.z:r4.y):(p.y>0.?r4.w:r4.x);
  float e=mix(2.7,2.,smoothstep(.62,1.,q/h));
  vec2 d=abs(p)-h+q, m=max(d,vec2(1e-4));
  float f=min(max(d.x,d.y),0.)+pow(pow(m.x,e)+pow(m.y,e),1./e)-q;
  if(amp>.0004){
    float l=length(p), t=atan(p.y,p.x)-turn.x;
    float w=(lobe.y*cos(lobe.x*t)+lobe.w*cos(lobe.z*t))*b.z*smoothstep(.15,.9,l/h);
    float g=(lobe.y*lobe.x+lobe.w*lobe.z)*b.z/max(l,h*.55);
    f=(f-w)/sqrt(1.+g*g*.5);}
  return f;}

// The weight of each light at a point: one per lobe when the mark is whole, one
// after the other along the diagonal when it is two halves.
void weights(vec2 p,out float w[5]){
  vec2 q=p-mid; float s=0., line[5];
  float far=max(length(q)-.4,0.)*6., k=26./(1.+far*far);
  float t=clamp(dot(q,vec2(.70711,-.70711))/len+.5,0.,1.)+phase; t=abs(mod(t+1.,2.)-1.)*4.;
  for(int i=0;i<5;i++){
    float a=(float(i)-phase)*1.25664-1.5708; vec2 d=q-vec2(cos(a),sin(a))*.36;
    float r=exp(-dot(d,d)*k)+1e-5/(1.+dot(d,d));
    float x=max(1.-abs(t-float(i)),0.); x=x*x*(3.-2.*x);
    w[i]=r; s+=r; line[i]=x;}
  for(int i=0;i<5;i++)w[i]=mix(line[i],w[i]/s,around);}

float mark(vec2 p){
  float a=one(body[0],corner[0],p), b=one(body[1],corner[1],p);
  float h=clamp(.5+.5*(a-b)/fuse,0.,1.);
  return mix(a,b,h)-fuse*h*(1.-h)*body[0].w;}
`;

  // The relief of the letters: their shape blurred by a little (r) and by more
  // (g), one axis at a time. Its slope is which way the glass faces.
  const BLUR = `${HEAD}
void main(){
  vec2 uv=gl_FragCoord.xy/res, s=vec2(0), all=vec2(0);
  for(int i=-16;i<=16;i++){
    float t=float(i)/16.*3.; vec2 k=vec2(exp(-t*t*.5));
    vec2 a=uv+axis*t*${SOFT}, b=uv+axis*t*${WIDER};
    s+=k*(axis.x>0.?vec2(texture(name,a).r,texture(name,b).r):vec2(texture(relief,a).r,texture(relief,b).g)); all+=k;}
  o=vec4(s/all,0.,1.);
}`;

  const FRAGMENT = `${HEAD}${SHAPE}
void main(){
  vec2 uv=gl_FragCoord.xy/res, p=(vec2(uv.x,1.-uv.y)-home)*room;
  float d=mark(p), x=max(d,0.), letter=texture(name,uv).r;
  float near=exp(-x*118./(4.+5.*glow)), away=exp(-x*118./(10.+24.*glow));
  if(d>0.&&away*glow<.004&&letter<.004){o=vec4(0);return;}
  float w[5]; weights(p,w);
  vec3 c=vec3(0),hc=vec3(0);
  for(int i=0;i<5;i++){c+=lab[i]*w[i];hc+=labh[i]*w[i];}
  c=rgb(c); hc=rgb(hc);
  float cov=clamp(.5-d/px,0.,1.);
  vec3 light=(c*near*1.24+hc*away)*glow;
  float veil=min((near*.76+away*.68)*glow,.92);
  // Fade before the canvas ends, so the halo never shows an edge.
  float rim=smoothstep(1.15,.62,length(p));
  light*=rim; veil*=rim;
  // On a dark ground light adds; on a light one it tints, like colour through glass.
  vec4 halo=dark>.5?vec4(light,min(max(light.r,max(light.g,light.b)),1.)):vec4(min(light/max(veil*1.35,.001),1.)*veil,veil);

  if(letter>.004){
    vec2 e=vec2(.0025)/vec2(${WIDE},${TALL});
    vec2 gx=texture(relief,uv+vec2(e.x,0)).rg-texture(relief,uv-vec2(e.x,0)).rg;
    vec2 gy=texture(relief,uv+vec2(0,e.y)).rg-texture(relief,uv-vec2(0,e.y)).rg;
    // Which way the glass leans, out of the letter: a thin edge and a wide one.
    vec2 thin=vec2(-gx.r,gy.r)*3.26, wide=vec2(-gx.g,gy.g)*13.;
    vec2 to=normalize(mid-p);
    // The glass bends what it shows, so its colours slide along the edges.
    float u[5]; weights(p+wide*.5,u);
    vec3 bent=vec3(0); for(int i=0;i<5;i++)bent+=lab[i]*u[i];
    bent=rgb(bent);
    float lamp=exp(-x*.58)*(.7+.4*glow);
    float face=clamp(dot(wide,to),0.,1.), back=clamp(-dot(wide,to),0.,1.), line=clamp(dot(thin,to),0.,1.);
    float tint=min((face*.85+back*.4+exp(-x*3.4)*.5)*lamp,.95);
    float hot=line*line*lamp*(dark>.5?.35:.8);
    vec4 glass=vec4(bent*tint,tint);
    glass=vec4(mix(bent,vec3(1.),.6)*hot,hot)+glass*(1.-hot);
    halo=mix(halo,glass,letter);}

  vec3 skin=mix(c,vec3(1.),around*.18*exp(min(d,0.)*45.));
  float edge=smoothstep(1.7,.3,abs(d/px+.85));
  skin=mix(skin,vec3(1.),edge*.22);
  o=vec4(skin,1.)*cov+halo*(1.-cov);
  float n=fract(sin(dot(gl_FragCoord.xy,vec2(12.9898,78.233)))*43758.5453)-.5;
  o=clamp(o+n/255.*step(.004,o.a),0.,1.); o.rgb=min(o.rgb,o.a);
}`;

  // Springs: stiffness, damping ratio.
  const spring = (v, k, z) => ({ v, t: v, d: 0, k, c: 2 * z * Math.sqrt(k) });
  function step(s, dt) {
    if (s.v === s.t && !s.d) return false;
    if (calm.matches) { s.v = s.t; s.d = 0; return true; }
    for (let left = dt; left > 0; left -= 0.004) {
      const h = Math.min(left, 0.004);
      s.d += (s.k * (s.t - s.v) - s.c * s.d) * h;
      s.v += s.d * h;
    }
    if (Math.abs(s.t - s.v) < 2e-4 && Math.abs(s.d) < 4e-3) { s.v = s.t; s.d = 0; }
    return true;
  }

  const half = (i) => ({
    x: spring(0, 150 + i * 24, 0.8), y: spring(0, 150 + i * 24, 0.8), w: spring(FORMS[0].size / 2, 230, 0.6),
    r: [0, 1, 2, 3].map(() => spring(1, 230, 0.6)),
  });
  const halves = [half(0), half(1)];
  const depth = [spring(FORMS[0].a, 230, 0.6), spring(0, 230, 0.6)];
  const count = [5, 0];
  const phase = spring(0, 60, 0.9), around = spring(1, 260, 1), glow = spring(0.62, 1600, 1);
  const len = spring(1, 150, 0.8), fuse = spring(0.1, 230, 0.8), stick = spring(0, 230, 0.8);
  const all = [...halves.flatMap((h) => [h.x, h.y, h.w, ...h.r]), ...depth, phase, around, glow, len, fuse, stick];

  let form = 0, lap = 0, slot = 0, leanX = 0, leanY = 0;

  function aim() {
    const f = FORMS[form], parted = f.gap > 0;
    halves.forEach((h, i) => {
      const side = i ? 1 : -1, pull = parted ? side * 0.6 : 1;
      h.x.t = side * f.gap + leanX * pull;
      h.y.t = -side * f.gap + leanY * pull;
      h.w.t = f.size / 2;
      const r = f.r || HALF[i];
      h.r.forEach((s, k) => { s.t = r[k]; });
    });
    around.t = parted ? 0 : 1;
    stick.t = parted ? 1 : 0;
    fuse.t = f.fuse;
    len.t = (f.gap * Math.SQRT2 + f.size / 2) * 1.72;
  }
  function to(next) {
    if (next === form) return;
    form = next;
    const f = FORMS[form];
    // Lobes grow and shrink; a different number of them takes the other slot,
    // so five never slide into four.
    if (f.n && count[slot] !== f.n) { depth[slot].t = 0; slot = 1 - slot; count[slot] = f.n; }
    depth[slot].t = f.a;
    if (!f.a) depth[1 - slot].t = 0;
    phase.t = form === 0 ? 0 : phase.t + 1;
    glow.t = 0.95;
    setTimeout(() => { glow.t = 0.62; wake(); }, 520);
    aim();
    wake();
  }
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  async function play() {
    if (calm.matches) return;
    const mine = ++lap;
    for (let i = 1; i <= FORMS.length; i++) {
      to(i % FORMS.length);
      await wait(1050);
      if (mine !== lap) return;
      if (!seen) { to(0); return; }
    }
  }

  // The program. Compiling is left to the browser's own threads: the page asks
  // whether it is ready instead of waiting for it.
  let blur, final, frame = 0, last = 0, seen = false, ready = false, lost = false;
  let quality = 1, late = 0, early = 0;

  function program(source) {
    const made = gl.createProgram();
    for (const [type, text] of [[gl.VERTEX_SHADER, VERTEX], [gl.FRAGMENT_SHADER, source]]) {
      const s = gl.createShader(type);
      gl.shaderSource(s, text);
      gl.compileShader(s);
      gl.attachShader(made, s);
    }
    gl.linkProgram(made);
    return { made, at: {} };
  }
  function build() {
    const both = [blur, final] = [BLUR, FRAGMENT].map(program);
    const ext = gl.getExtension("KHR_parallel_shader_compile");
    const check = () => {
      if (lost) return;
      if (ext && both.some((p) => !gl.getProgramParameter(p.made, ext.COMPLETION_STATUS_KHR))) { setTimeout(check, 16); return; }
      for (const p of both) {
        if (!gl.getProgramParameter(p.made, gl.LINK_STATUS)) { console.warn(gl.getProgramInfoLog(p.made)); return; }
        gl.useProgram(p.made);
        for (let i = gl.getProgramParameter(p.made, gl.ACTIVE_UNIFORMS); i--;) {
          const n = gl.getActiveUniform(p.made, i).name;
          p.at[n.replace("[0]", "")] = gl.getUniformLocation(p.made, n);
        }
        gl.uniform2fv(p.at.room || null, ROOM);
        gl.uniform2fv(p.at.home || null, HOME);
        gl.uniform2f(p.at.turn || null, -Math.PI / 2, 0);
        gl.uniform1i(p.at.name || null, 0);
        gl.uniform1i(p.at.relief || null, 1);
      }
      ready = true;
      size();
      colours();
      draw();
      host.classList.add("live");
      wake();
    };
    check();
  }

  // The letters, as wide as the canvas, and their relief. Half floats keep its
  // slopes smooth.
  const fine = gl.getExtension("EXT_color_buffer_float") || gl.getExtension("EXT_color_buffer_half_float");
  const letters = document.querySelector(".name path"), letterBox = document.querySelector(".name svg").viewBox.baseVal;
  let ink = null, relief = null;
  function sheet(w, h, from) {
    const t = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, t);
    if (from) gl.texImage2D(gl.TEXTURE_2D, 0, gl.R8, gl.RED, gl.UNSIGNED_BYTE, from);
    else gl.texImage2D(gl.TEXTURE_2D, 0, fine ? gl.RGBA16F : gl.RGBA8, w, h, 0, gl.RGBA, fine ? gl.HALF_FLOAT : gl.UNSIGNED_BYTE, null);
    if (from) gl.generateMipmap(gl.TEXTURE_2D);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, from ? gl.LINEAR_MIPMAP_LINEAR : gl.LINEAR);
    for (const k of [gl.TEXTURE_WRAP_S, gl.TEXTURE_WRAP_T]) gl.texParameteri(gl.TEXTURE_2D, k, gl.CLAMP_TO_EDGE);
    if (from) return { t };
    const f = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, f);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    return { t, f, w, h };
  }
  function lay(w, h) {
    for (const s of [ink, relief]) if (s) { gl.deleteTexture(s.t); if (s.f) gl.deleteFramebuffer(s.f); }
    const page = document.createElement("canvas"), pen = page.getContext("2d");
    page.width = w;
    page.height = h;
    pen.fillRect(0, 0, w, h);
    const em = w / WIDE, k = em / EM_UNITS;
    pen.setTransform(k, 0, 0, k, -LEFT * em - letterBox.x * k, (0.2 - TOP) * em - letterBox.y * k);
    pen.fillStyle = "#fff";
    pen.fill(new Path2D(letters.getAttribute("d")));
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
    ink = sheet(w, h, page);
    const half = sheet(w >> 1, h >> 1);
    relief = sheet(w >> 1, h >> 1);
    gl.useProgram(blur.made);
    gl.uniform2f(blur.at.axis, 1 / WIDE, 0);
    pass(blur, half, null);
    gl.uniform2f(blur.at.axis, 0, 1 / TALL);
    pass(blur, relief, half);
    gl.deleteTexture(half.t);
    gl.deleteFramebuffer(half.f);
  }

  // The lights are mixed in OKLab, so two of them never meet in grey. They go to
  // the GPU already converted: a pixel only converts back.
  function oklab(hex) {
    const [r, g, b] = [hex >> 16, (hex >> 8) & 255, hex & 255].map((v) => (v / 255) ** 2.2);
    const l = Math.cbrt(0.4122 * r + 0.5363 * g + 0.0514 * b);
    const m = Math.cbrt(0.2119 * r + 0.6807 * g + 0.1074 * b);
    const s = Math.cbrt(0.0883 * r + 0.2817 * g + 0.63 * b);
    return [0.2105 * l + 0.7936 * m - 0.0041 * s, 1.978 * l - 2.4286 * m + 0.4506 * s, 0.0259 * l + 0.7828 * m - 0.8087 * s];
  }
  const system = matchMedia("(prefers-color-scheme: dark)");
  function colours() {
    if (!ready) return;
    const dark = root.dataset.theme ? root.dataset.theme === "dark" : system.matches;
    gl.useProgram(final.made);
    gl.uniform1f(final.at.dark, dark ? 1 : 0);
    gl.uniform3fv(final.at.lab, LIGHT.flatMap(oklab));
    gl.uniform3fv(final.at.labh, HALO[dark ? "dark" : "light"].flatMap(oklab));
  }

  let side = 0; // the canvas's width in CSS pixels
  function size() {
    if (!ready || !side) return;
    const w = Math.max(8, Math.round(side * Math.min(devicePixelRatio || 1, 2) * quality)), h = Math.round((w * TALL) / WIDE);
    if (canvas.width === w && ink) return;
    canvas.width = w;
    canvas.height = h;
    lay(w, h);
  }

  const bodies = new Float32Array(8), corners = new Float32Array(8);
  function pass(p, to, from) {
    const w = to ? to.w : canvas.width, h = to ? to.h : canvas.height, at = p.at;
    gl.useProgram(p.made);
    gl.bindFramebuffer(gl.FRAMEBUFFER, to ? to.f : null);
    gl.viewport(0, 0, w, h);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, ink.t);
    gl.activeTexture(gl.TEXTURE1);
    gl.bindTexture(gl.TEXTURE_2D, from ? from.t : null);
    gl.uniform2f(at.res, w, h);
    gl.uniform1f(at.px || null, ROOM[0] / w);
    gl.uniform4fv(at.body || null, bodies);
    gl.uniform4fv(at.corner || null, corners);
    gl.uniform4f(at.lobe || null, count[0], Math.abs(depth[0].v), count[1], Math.abs(depth[1].v));
    // The light rides on the halves, so it never gets ahead of them.
    gl.uniform2f(at.mid || null, (halves[0].x.v + halves[1].x.v) / 2, (halves[0].y.v + halves[1].y.v) / 2);
    gl.uniform1f(at.fuse || null, Math.max(fuse.v, 0.01));
    gl.uniform1f(at.phase || null, phase.v);
    gl.uniform1f(at.around || null, Math.min(1, Math.max(0, around.v)));
    gl.uniform1f(at.glow || null, Math.max(0, glow.v));
    gl.uniform1f(at.len || null, len.v);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }
  function draw() {
    if (!ink) return;
    halves.forEach((h, i) => {
      bodies.set([h.x.v, h.y.v, Math.max(h.w.v, 0.01), stick.v], i * 4);
      h.r.forEach((s, k) => { corners[i * 4 + k] = Math.max(0, s.v); });
    });
    pass(final, null, relief);
  }

  // A late frame is one that missed its turn on a 60 Hz screen. Six in a row
  // lower the resolution a step.
  function tick(now) {
    frame = 0;
    const gap = last ? now - last : 0;
    last = now;
    if (gap > 22 && gap < 200) { late++; early = 0; } else if (++early > 8) late = 0;
    if (late > 5 && quality > 0.45) { quality *= 0.75; late = 0; size(); }
    const dt = Math.min(gap / 1000, 0.034);
    let moving = !gap;
    for (const s of all) moving = step(s, dt) || moving;
    draw();
    if (moving) wake(); else last = 0;
  }
  function wake() {
    if (!frame && ready && seen && !document.hidden) frame = requestAnimationFrame(tick);
  }
  function sleep() {
    cancelAnimationFrame(frame);
    frame = 0;
    last = 0;
  }

  len.v = len.t = (FORMS[0].size / 2) * 1.72;
  aim();

  new ResizeObserver(([e]) => {
    side = e.contentRect.width;
    size();
    if (ready) draw();
  }).observe(canvas);

  let greeted = false;
  new IntersectionObserver(([e]) => {
    seen = e.isIntersecting;
    if (!seen) { sleep(); return; }
    wake();
    if (!greeted) { greeted = true; setTimeout(() => { if (form === 0) play(); }, 900); }
  }, { threshold: 0.3 }).observe(host);
  document.addEventListener("visibilitychange", () => (document.hidden ? sleep() : wake()));

  const recolour = () => { colours(); if (ready) draw(); };
  system.addEventListener("change", recolour);
  new MutationObserver(recolour).observe(root, { attributes: true, attributeFilter: ["data-theme"] });

  host.addEventListener("click", () => { lap++; to((form + 1) % FORMS.length); });

  // Leaning: the hero's box is measured once, not on every move.
  const hero = host.closest(".hero");
  let box = null;
  const forget = () => { box = null; };
  addEventListener("scroll", forget, { passive: true });
  addEventListener("resize", forget, { passive: true });
  if (matchMedia("(hover: hover)").matches) {
    hero.addEventListener("pointermove", (e) => {
      if (calm.matches) return;
      box = box || host.getBoundingClientRect();
      const reach = (v) => Math.max(-1, Math.min(1, v / 320)) * 0.06;
      leanX = reach(e.clientX - box.left - box.width / 2);
      leanY = reach(e.clientY - box.top - box.height / 2);
      aim();
      wake();
    }, { passive: true });
    hero.addEventListener("pointerleave", () => { leanX = leanY = 0; aim(); wake(); });
  }

  canvas.addEventListener("webglcontextlost", (e) => { e.preventDefault(); lost = true; ready = false; ink = relief = null; sleep(); host.classList.remove("live"); });
  canvas.addEventListener("webglcontextrestored", () => { lost = false; build(); });

  build();
})();

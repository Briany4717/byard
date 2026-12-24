// Aurora as the loader: the mark of the home page's hero, with its forms, its
// springs and its light (site/aurora.js), without the glass name beside it.
//
// It means one thing: something is working. It rests as the mark, goes through
// its forms while there is work and comes home before it stops. A mark that rests
// draws nothing. One WebGL context draws for all of them.
//
//   <span class="aurora" style="--m:22px"></span>
//   aurora(element).work(true)
{
  const calm = matchMedia("(prefers-reduced-motion: reduce)"), root = document.documentElement;
  const system = matchMedia("(prefers-color-scheme: dark)");
  const dark = () => (root.dataset.theme ? root.dataset.theme === "dark" : system.matches);
  const ROOM = 2.3, STEP = 1050; // the canvas in marks, and how long a form stays

  const FORMS = [
    { r: [1, 1, 1, 1], n: 5, a: 0.1, size: 0.94, gap: 0, fuse: 0.1 },
    { r: null, n: 0, a: 0, size: 0.5, gap: 0.25, fuse: 0.1 },
    { r: [1, 1, 1, 1], n: 0, a: 0, size: 0.5, gap: 0.2, fuse: 0.4 },
    { r: [1, 1, 1, 1], n: 4, a: 0.13, size: 0.9, gap: 0, fuse: 0.1 },
    { r: [0.56, 0.56, 0.56, 0.56], n: 0, a: 0, size: 0.5, gap: 0.235, fuse: 0.1 },
    { r: [1, 1, 1, 1], n: 9, a: 0.055, size: 0.84, gap: 0, fuse: 0.1 },
  ];
  const HALF = [[1, 0.1, 1, 1], [1, 1, 1, 0.1]];
  const LIGHT = [0x0a84ff, 0x00e36f, 0xffb800, 0xff2f4e, 0x8b2eff];
  const HALO = {
    dark: [0x0050ff, 0x00c26a, 0xff8a00, 0xff0f4b, 0x6a00ff],
    light: [0x7cc4ff, 0x7be3b0, 0xffd07a, 0xff9c8a, 0xc0a8ff],
  };
  const VERTEX = `#version 300 es
void main(){vec2 p=vec2((gl_VertexID<<1)&2,gl_VertexID&2);gl_Position=vec4(p*2.-1.,0.,1.);}`;
  const FRAGMENT = `#version 300 es
precision highp float;
out vec4 o;
uniform float side,px,dark,fuse,phase,around,glow,len;
uniform vec4 body[2],corner[2],lobe;
uniform vec2 mid;
uniform vec3 lab[5],labh[5];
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
    float l=length(p), t=atan(p.y,p.x)+1.5708;
    float w=(lobe.y*cos(lobe.x*t)+lobe.w*cos(lobe.z*t))*b.z*smoothstep(.15,.9,l/h);
    float g=(lobe.y*lobe.x+lobe.w*lobe.z)*b.z/max(l,h*.55);
    f=(f-w)/sqrt(1.+g*g*.5);}
  return f;}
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
void main(){
  vec2 uv=gl_FragCoord.xy/side, p=(vec2(uv.x,1.-uv.y)-.5)*${ROOM.toFixed(1)};
  float d=mark(p), x=max(d,0.);
  float near=exp(-x*118./(4.+5.*glow)), away=exp(-x*118./(10.+24.*glow));
  if(d>0.&&away*glow<.004){o=vec4(0);return;}
  float w[5]; weights(p,w);
  vec3 c=vec3(0),hc=vec3(0);
  for(int i=0;i<5;i++){c+=lab[i]*w[i];hc+=labh[i]*w[i];}
  c=rgb(c); hc=rgb(hc);
  float cov=clamp(.5-d/px,0.,1.);
  vec3 light=(c*near*1.24+hc*away)*glow;
  float veil=min((near*.76+away*.68)*glow,.92), rim=smoothstep(1.15,.62,length(p));
  light*=rim; veil*=rim;
  vec4 halo=dark>.5?vec4(light,min(max(light.r,max(light.g,light.b)),1.)):vec4(min(light/max(veil*1.35,.001),1.)*veil,veil);
  vec3 skin=mix(c,vec3(1.),around*.18*exp(min(d,0.)*45.));
  skin=mix(skin,vec3(1.),smoothstep(1.7,.3,abs(d/px+.85))*.22);
  o=vec4(skin,1.)*cov+halo*(1.-cov);
  float n=fract(sin(dot(gl_FragCoord.xy,vec2(12.9898,78.233)))*43758.5453)-.5;
  o=clamp(o+n/255.*step(.004,o.a),0.,1.); o.rgb=min(o.rgb,o.a);
}`;

  const oklab = (hex) => {
    const [r, g, b] = [hex >> 16, (hex >> 8) & 255, hex & 255].map((v) => (v / 255) ** 2.2);
    const l = Math.cbrt(0.4122 * r + 0.5363 * g + 0.0514 * b), m = Math.cbrt(0.2119 * r + 0.6807 * g + 0.1074 * b), s = Math.cbrt(0.0883 * r + 0.2817 * g + 0.63 * b);
    return [0.2105 * l + 0.7936 * m - 0.0041 * s, 1.978 * l - 2.4286 * m + 0.4506 * s, 0.0259 * l + 0.7828 * m - 0.8087 * s];
  };

  // The one context, and its program.
  const sheet = document.createElement("canvas");
  sheet.width = sheet.height = 320;
  const gl = sheet.getContext("webgl2", { alpha: true, premultipliedAlpha: true, antialias: false, depth: false, stencil: false });
  let at = null;
  function build() {
    const made = gl.createProgram();
    for (const [type, text] of [[gl.VERTEX_SHADER, VERTEX], [gl.FRAGMENT_SHADER, FRAGMENT]]) {
      const s = gl.createShader(type);
      gl.shaderSource(s, text);
      gl.compileShader(s);
      gl.attachShader(made, s);
    }
    gl.linkProgram(made);
    if (!gl.getProgramParameter(made, gl.LINK_STATUS)) { console.warn(gl.getProgramInfoLog(made)); return; }
    gl.useProgram(made);
    at = {};
    for (let i = gl.getProgramParameter(made, gl.ACTIVE_UNIFORMS); i--;) {
      const n = gl.getActiveUniform(made, i).name;
      at[n.replace("[0]", "")] = gl.getUniformLocation(made, n);
    }
    colours();
  }
  function colours() {
    if (!at) return;
    gl.uniform1f(at.dark, dark() ? 1 : 0);
    gl.uniform3fv(at.lab, LIGHT.flatMap(oklab));
    gl.uniform3fv(at.labh, HALO[dark() ? "dark" : "light"].flatMap(oklab));
  }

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

  const marks = new Set();
  let frame = 0, last = 0;
  function tick(now) {
    frame = 0;
    const dt = last ? Math.min((now - last) / 1000, 0.034) : 0;
    last = now;
    let moving = false;
    for (const m of marks) moving = m.step(dt) || moving;
    if (moving) wake(); else last = 0;
  }
  const wake = () => { if (!frame && at && !document.hidden) frame = requestAnimationFrame(tick); };

  function make(host) {
    const canvas = document.createElement("canvas"), pen = canvas.getContext("2d");
    const rest = +(host.dataset.rest || 0.62); // how much light it keeps while nothing works
    host.append(canvas);
    const half = (i) => ({
      x: spring(0, 150 + i * 24, 0.8), y: spring(0, 150 + i * 24, 0.8), w: spring(FORMS[0].size / 2, 230, 0.6),
      r: [0, 1, 2, 3].map(() => spring(1, 230, 0.6)),
    });
    const halves = [half(0), half(1)], depth = [spring(FORMS[0].a, 230, 0.6), spring(0, 230, 0.6)], count = [5, 0];
    const phase = spring(0, 60, 0.9), around = spring(1, 260, 1), glow = spring(rest, 1600, 1);
    const len = spring((FORMS[0].size / 2) * 1.72, 150, 0.8), fuse = spring(0.1, 230, 0.8), stick = spring(0, 230, 0.8);
    const all = [...halves.flatMap((h) => [h.x, h.y, h.w, ...h.r]), ...depth, phase, around, glow, len, fuse, stick];
    let form = 0, slot = 0, timer = 0, dirty = true, side = 0;

    function to(next) {
      if (next === form) return;
      form = next;
      const f = FORMS[form], parted = f.gap > 0;
      halves.forEach((h, i) => {
        const s = i ? 1 : -1;
        h.x.t = s * f.gap;
        h.y.t = -s * f.gap;
        h.w.t = f.size / 2;
        (f.r || HALF[i]).forEach((r, k) => { h.r[k].t = r; });
      });
      around.t = parted ? 0 : 1;
      stick.t = parted ? 1 : 0;
      fuse.t = f.fuse;
      len.t = (f.gap * Math.SQRT2 + f.size / 2) * 1.72;
      if (f.n && count[slot] !== f.n) { depth[slot].t = 0; slot = 1 - slot; count[slot] = f.n; }
      depth[slot].t = f.a;
      if (!f.a) depth[1 - slot].t = 0;
      phase.t = form === 0 ? 0 : phase.t + 1;
      glow.t = 0.95;
      setTimeout(() => { glow.t = form ? 0.62 : rest; wake(); }, 520);
      wake();
    }
    const m = {
      host,
      next() { to((form + 1) % FORMS.length); },
      // Goes through its forms while `on`, and comes home when it is over.
      work(on) {
        if (on === !!timer) return;
        clearInterval(timer);
        timer = 0;
        host.classList.toggle("working", on);
        if (on && !calm.matches) { m.next(); timer = setInterval(m.next, STEP); }
        if (!on) to(0);
      },
      step(dt) {
        if (!canvas.isConnected) { clearInterval(timer); marks.delete(m); return false; }
        let moving = dirty;
        for (const s of all) moving = step(s, dt) || moving;
        if (moving && side) draw();
        return moving && !!side;
      },
      dirty() { dirty = true; wake(); },
    };
    function draw() {
      dirty = false;
      const w = Math.max(8, Math.round(side * Math.min(devicePixelRatio || 1, 2)));
      if (canvas.width !== w) canvas.width = canvas.height = w;
      if (sheet.width < w) {
        // The first copy after a resize can be of the old size: draw once more.
        sheet.width = sheet.height = w;
        dirty = true;
        requestAnimationFrame(wake);
      }
      gl.viewport(0, 0, w, w);
      gl.enable(gl.SCISSOR_TEST);
      gl.scissor(0, 0, w, w);
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT);
      gl.uniform1f(at.side, w);
      gl.uniform1f(at.px, ROOM / w);
      gl.uniform4fv(at.body, halves.flatMap((h) => [h.x.v, h.y.v, Math.max(h.w.v, 0.01), stick.v]));
      gl.uniform4fv(at.corner, halves.flatMap((h) => h.r.map((s) => Math.max(0, s.v))));
      gl.uniform4f(at.lobe, count[0], Math.abs(depth[0].v), count[1], Math.abs(depth[1].v));
      gl.uniform2f(at.mid, (halves[0].x.v + halves[1].x.v) / 2, (halves[0].y.v + halves[1].y.v) / 2);
      gl.uniform1f(at.fuse, Math.max(fuse.v, 0.01));
      gl.uniform1f(at.phase, phase.v);
      gl.uniform1f(at.around, Math.min(1, Math.max(0, around.v)));
      gl.uniform1f(at.glow, Math.max(0, glow.v));
      gl.uniform1f(at.len, len.v);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      pen.clearRect(0, 0, w, w);
      pen.drawImage(sheet, 0, sheet.height - w, w, w, 0, 0, w, w);
      host.classList.add("live");
    }
    new ResizeObserver(([e]) => { side = e.contentRect.width; m.dirty(); }).observe(canvas);
    marks.add(m);
    return m;
  }

  const known = new WeakMap(), none = { work(on) { this.host && this.host.classList.toggle("working", on); }, next() {}, dirty() {} };
  window.aurora = (host) => {
    if (!known.has(host)) known.set(host, gl ? make(host) : { ...none, host });
    return known.get(host);
  };
  const again = () => { colours(); for (const m of marks) m.dirty(); };
  system.addEventListener("change", again);
  new MutationObserver(again).observe(root, { attributes: true, attributeFilter: ["data-theme"] });
  document.addEventListener("visibilitychange", () => { last = 0; wake(); });
  if (gl) {
    sheet.addEventListener("webglcontextlost", (e) => { e.preventDefault(); at = null; for (const m of marks) m.host.classList.remove("live"); });
    sheet.addEventListener("webglcontextrestored", () => { build(); again(); });
    build();
  }
}

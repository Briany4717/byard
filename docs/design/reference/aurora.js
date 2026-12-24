"use strict";
// Light. At rest a piece has one colour and glows with it; the five lights only
// answer a hand: under the pointer, and running round the edge from where you
// press. The waiting mark is the one place where they stay.
{
  const root = document.documentElement, calm = matchMedia("(prefers-reduced-motion: reduce)"), TURN = Math.PI * 2;
  const $$ = (s, e = document) => [...e.querySelectorAll(s)];
  const system = matchMedia("(prefers-color-scheme: light)");
  const isDark = () => (root.dataset.theme || (getComputedStyle(root).colorScheme.includes("light") && system.matches ? "light" : "dark")) !== "light";

  // ---- The edge under the hand
  const EDGE = ".btn,.ib,.chip,.row,.card,.fold,.field>div,.seg,.stepper,.menu button,.draw button,.days button,.pane,.reel>div,.orders>article,.new,.scrub,.slot";
  let near = [], asked = 0, at = null;
  const cool = (e) => e.style.setProperty("--heat", 0);
  const warm = () => {
    asked = 0;
    const { x, y, reach, target } = at, home = target.closest && target.closest(".demo,.win,.site"), now = [];
    if (home) for (const e of $$(EDGE, home)) {
      const b = e.getBoundingClientRect(), d = Math.hypot(Math.max(b.left - x, 0, x - b.right), Math.max(b.top - y, 0, y - b.bottom));
      if (d > reach) continue;
      e.style.setProperty("--mx", `${x - b.left}px`);
      e.style.setProperty("--my", `${y - b.top}px`);
      e.style.setProperty("--heat", (1 - (d / reach) * 0.85).toFixed(2));
      now.push(e);
    }
    for (const e of near) if (!now.includes(e)) cool(e);
    near = now;
  };
  const feel = (e, reach) => { at = { x: e.clientX, y: e.clientY, target: e.target, reach }; if (!asked) asked = requestAnimationFrame(warm); };
  addEventListener("pointermove", (e) => { if (e.pointerType === "mouse" || e.buttons) feel(e, 44); }, { passive: true });
  addEventListener("pointerdown", (e) => feel(e, 44), { passive: true });
  for (const n of ["pointerup", "pointercancel"]) addEventListener(n, (e) => { if (e.pointerType !== "mouse") setTimeout(() => { near.forEach(cool); near = []; }, 200); }, { passive: true });

  // ---- A press: light enters where the finger is and runs round the edge.
  const PRESS = ".btn,.ib,.chip,button.row,button.card,.seg button,.menu button,.draw button,.days button,.nav button,.tabs button,.fold summary";
  const strike = (b, x, y) => {
    const e = b.closest(".seg,.fold") || b, r = e.getBoundingClientRect(), i = document.createElement("i");
    i.className = "strike";
    i.style.cssText = `--mx:${x - r.left}px;--my:${y - r.top}px;--far:${Math.hypot(Math.max(x - r.left, r.right - x), Math.max(y - r.top, r.bottom - y))}px`;
    e.append(i);
    setTimeout(() => i.remove(), 900);
  };
  addEventListener("pointerdown", (e) => {
    const b = !e.button && e.target.closest && e.target.closest(PRESS);
    if (b && !b.disabled && !calm.matches) strike(b, e.clientX, e.clientY);
  }, { passive: true });
  addEventListener("click", (e) => {
    const b = !e.detail && e.target.closest && e.target.closest(PRESS);
    if (b && !calm.matches) { const r = b.getBoundingClientRect(); strike(b, r.left + r.width / 2, r.top + r.height / 2); }
  });

  // ---- A value on a line. The input keeps the hand, the keyboard and the reader.
  const scrub = (box) => {
    const ins = $$("input", box), names = ins.length > 1 ? ["--a", "--z"] : ["--z"];
    let moved = 0;
    const set = () => ins.forEach((i, k) => box.style.setProperty(names[k], (i.value - i.min) / (i.max - i.min)));
    for (const i of ins) {
      i.addEventListener("pointerdown", () => { moved = 0; box.classList.add("held"); });
      i.addEventListener("input", () => { if (++moved > 1) box.classList.add("drag"); set(); });
      i.addEventListener("focus", () => box.classList.toggle("focus", root.classList.contains("keys")));
      i.addEventListener("blur", () => box.classList.remove("focus"));
    }
    for (const n of ["pointerup", "pointercancel"]) addEventListener(n, () => box.classList.remove("held", "drag"));
    set();
    return set;
  };

  // ---- A tube of light, drawn as the mark in the hero is: a white core, a close
  // glow and a wide, more saturated one. One context draws for everybody.
  const LIGHT = [0x0a84ff, 0x00e36f, 0xffb800, 0xff2f4e, 0x8b2eff];
  const HALO = { dark: [0x0050ff, 0x00c26a, 0xff8a00, 0xff0f4b, 0x6a00ff], light: [0x7cc4ff, 0x7be3b0, 0xffd07a, 0xff9c8a, 0xc0a8ff] };
  const oklab = (hex) => {
    const [r, g, b] = [hex >> 16, (hex >> 8) & 255, hex & 255].map((v) => (v / 255) ** 2.2);
    const l = Math.cbrt(0.4122 * r + 0.5363 * g + 0.0514 * b), m = Math.cbrt(0.2119 * r + 0.6807 * g + 0.1074 * b), s = Math.cbrt(0.0883 * r + 0.2817 * g + 0.63 * b);
    return [0.2105 * l + 0.7936 * m - 0.0041 * s, 1.978 * l - 2.4286 * m + 0.4506 * s, 0.0259 * l + 0.7828 * m - 0.8087 * s];
  };
  const FRAGMENT = `#version 300 es
precision highp float;
out vec4 o;
uniform vec2 res; uniform float px,dark,R,lobe,head,arc,one,spin,power;
uniform vec3 lab[5],labh[5];
const float T=6.2831853;
vec3 rgb(vec3 c){vec3 l=mat3(1.,1.,1.,.3963,-.1056,-.0895,.2158,-.0639,-1.2915)*c;l=l*l*l;
  c=mat3(4.0767,-1.2684,-.0042,-3.3077,2.6098,-.7034,.2310,-.3413,1.7076)*l;return pow(clamp(c,0.,1.),vec3(1./2.2));}
void main(){
  vec2 p=(gl_FragCoord.xy-res*.5)*px; float l=length(p), a=atan(p.x,p.y), t=fract(a/T+1.);
  float g=a-spin, r=R*(1.+lobe*cos(5.*g)), k=R*lobe*5.*sin(5.*g)/r, d=(l-r)/sqrt(1.+k*k);
  // Two lights, and the stronger wins: the lit stretch, and its ends as points,
  // so the glow closes round an end instead of stopping at an angle.
  float x1,e1,x2,e2=1.,x3=1e3,hot;
  float at=arc>=0.?arc:head, rr=R*(1.+lobe*cos(5.*(at*T-spin))); x2=length(p-rr*vec2(sin(at*T),cos(at*T)));
  if(arc>=0.){
    x1=t<=arc?abs(d):1e3; e1=mix(.55,1.,t/max(arc,.001)); x3=length(p-vec2(0.,R)); if(arc<=0.){e1=0.;e2=0.;x3=1e3;}
    hot=.35+.65*exp(-x2/9.); x1=max(x1-1.6,0.); x2=max(x2-1.6,0.); x3=max(x3-1.6,0.);
  }else{
    float u=fract(head-t); e1=.1+.9*exp(-u*2.7)*(1.-smoothstep(.8,1.,u))*smoothstep(0.,.045,u); hot=max(e1,exp(-x2/5.));
    x1=max(abs(d)-.7-.9*e1,0.); x2=max(x2-1.6,0.);
  }
  float c5=fract(t-spin/T)*5.; int i=int(c5)%5,j=(i+1)%5; float f=smoothstep(0.,1.,fract(c5));
  int m=int(one); vec3 c=one>=0.?lab[m]:mix(lab[i],lab[j],f), h=one>=0.?labh[m]:mix(labh[i],labh[j],f);
  c=rgb(c); h=rgb(h);
  float inside=arc>=0.?1.:smoothstep(0.,.55,l/R);
  float near=max(max(e1*exp(-x1/3.6),e2*exp(-x2/3.6)),.55*exp(-x3/3.6));
  float away=max(max(e1*exp(-x1/15.),e2*exp(-x2/15.)),.55*exp(-x3/15.))*inside;
  float core=max(max(exp(-x1*x1*1.1)*min(e1*1.5,1.),e2*exp(-x2*x2*1.1)),.8*exp(-x3*x3*1.1));
  vec3 light=(c*near*1.15+h*away*.62)*power; float veil=min((near*.76+away*.46)*power,.94);
  float fade=smoothstep(res.x*px*.5,res.x*px*.33,l); light*=fade; veil*=fade;
  vec4 air=dark>.5?vec4(light,min(max(light.r,max(light.g,light.b)),1.)):vec4(min(light/max(veil*1.35,.001),1.)*veil,veil);
  float white=core*hot*(dark>.5?.85:.12), body=core;
  vec4 tube=vec4(mix(c,vec3(1.),white),1.)*body;
  o=tube+air*(1.-body);
  float n=fract(sin(dot(gl_FragCoord.xy,vec2(12.9898,78.233)))*43758.5453)-.5;
  o=clamp(o+n/255.*step(.004,o.a),0.,1.); o.rgb=min(o.rgb,o.a);
}`;
  // The aurora: a soft field that falls from the top edge. At two fifths of the
  // height a fifth of it is left, at three fifths nothing; its lower edge drifts
  // and its colour crosses on the diagonal.
  const FIELD = `#version 300 es
precision highp float;
out vec4 o;
uniform vec2 res; uniform float dark,hue,time,power;
uniform vec3 labh[5];
vec3 rgb(vec3 c){vec3 l=mat3(1.,1.,1.,.3963,-.1056,-.0895,.2158,-.0639,-1.2915)*c;l=l*l*l;
  c=mat3(4.0767,-1.2684,-.0042,-3.3077,2.6098,-.7034,.2310,-.3413,1.7076)*l;return pow(clamp(c,0.,1.),vec3(1./2.2));}
void main(){
  vec2 p=gl_FragCoord.xy/res; p.y=1.-p.y;
  float wide=min(res.x/res.y,2.6), x=p.x*wide;
  float fall=.34*(1.+.13*sin(x*3.3+time*.55)+.08*sin(x*6.1-time*.41+1.3)+.04*sin(x*10.7+time*.3));
  float a=exp(-pow(p.y/fall,1.6));
  float side=min(p.x,1.-p.x)*wide; a*=mix(1.,smoothstep(-.12,.34,side),smoothstep(0.,.5,p.y)*.8+.2);
  a*=1.-.1*sin(x*2.1-time*.6)*sin(x*1.3+time*.35);
  float h=mod(hue+(p.x-.5)*.62-p.y*.7+.16*sin(x*2.7+time*.5)+10.,5.); int i=int(h)%5,j=(i+1)%5; float f=smoothstep(.0,1.,fract(h));
  vec3 c=rgb(mix(labh[i],labh[j],f));
  a*=power*smoothstep(0.,1.,power+1.-p.y*(1.-power)*2.);
  float n=fract(sin(dot(gl_FragCoord.xy,vec2(12.9898,78.233)))*43758.5453)-.5;
  a=clamp(a*(dark>.5?.8:.72)+n/200.*step(.003,a),0.,1.);
  o=dark>.5?vec4(c*a,a*.86):vec4(c*a,a);
  o.rgb=min(o.rgb,o.a);
}`;
  const stage = document.createElement("canvas"), gl = stage.getContext("webgl2", { alpha: true, premultipliedAlpha: true, antialias: false, depth: false });
  const make = (source, names) => {
    const prog = gl.createProgram(), at = { prog };
    for (const [k, s] of [[gl.VERTEX_SHADER, "#version 300 es\nvoid main(){vec2 p=vec2((gl_VertexID<<1)&2,gl_VertexID&2);gl_Position=vec4(p*2.-1.,0.,1.);}"], [gl.FRAGMENT_SHADER, source]]) {
      const x = gl.createShader(k);
      gl.shaderSource(x, s);
      gl.compileShader(x);
      gl.attachShader(prog, x);
    }
    gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) { console.error(gl.getProgramInfoLog(prog)); return null; }
    for (const n of names) at[n] = gl.getUniformLocation(prog, n);
    return at;
  };
  const TUBE = gl && make(FRAGMENT, ["res", "px", "dark", "R", "lobe", "head", "arc", "one", "spin", "power", "lab", "labh"]);
  const SKY = gl && make(FIELD, ["res", "dark", "hue", "time", "power", "labh"]);
  // Draws a program at a canvas's size and copies it there.
  const paint = (c, at, w, h, set) => {
    if (!at || !w || !h) return;
    if (c.width !== w || c.height !== h) { c.width = w; c.height = h; }
    if (stage.width < w || stage.height < h) { stage.width = Math.max(stage.width, w); stage.height = Math.max(stage.height, h); }
    const dark = isDark(), pen = c.getContext("2d");
    gl.useProgram(at.prog);
    gl.viewport(0, 0, w, h);
    gl.uniform2f(at.res, w, h);
    gl.uniform1f(at.dark, dark ? 1 : 0);
    if (at.lab) gl.uniform3fv(at.lab, LIGHT.flatMap(oklab));
    gl.uniform3fv(at.labh, HALO[dark ? "dark" : "light"].flatMap(oklab));
    set(at);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    pen.clearRect(0, 0, w, h);
    pen.drawImage(stage, 0, stage.height - h, w, h, 0, 0, w, h);
  };
  const tube = (c, o) => {
    const r = Math.min(devicePixelRatio || 1, 2), w = Math.round(c.clientWidth * r);
    paint(c, TUBE, w, w, (at) => { gl.uniform1f(at.px, 1 / r); for (const n of ["R", "lobe", "head", "arc", "one", "spin", "power"]) gl.uniform1f(at[n], o[n]); });
  };

  const live = new Set();
  let frame = 0, last = 0;
  const run = (now) => {
    const dt = last ? Math.max(0, Math.min(now - last, 34)) / 1000 : 1 / 60;
    last = now;
    for (const m of live) if (!m.step(dt)) live.delete(m);
    frame = live.size ? requestAnimationFrame(run) : 0;
  };
  const wake = (m) => { live.add(m); if (!frame) { last = 0; frame = requestAnimationFrame(run); } };
  const all = [];
  const seen = (el, fn) => new IntersectionObserver(([e]) => fn(e.isIntersecting)).observe(el);

  // Waiting: one light runs round the mark and leaves its five colours behind.
  const loader = (c) => {
    let t = 0.4, on = false;
    const me = {
      step(dt) {
        t += calm.matches ? 0 : dt;
        const lap = t / 1.9;
        tube(c, { R: c.clientWidth * 0.235, lobe: 0.085 + 0.045 * Math.cos(lap * TURN), head: (lap + 0.06 * Math.sin(lap * TURN)) % 1, arc: -1, one: -1, spin: lap * 0.9, power: 1.05 });
        return on && !calm.matches;
      },
    };
    all.push(me);
    seen(c, (v) => { on = v; if (v) wake(me); });
  };
  const ring = (c, tone) => {
    let v = 0, to = 0;
    const me = {
      set(n) { to = n; if (n < v) v = n; wake(me); },
      step(dt) {
        v = calm.matches ? to : v + (to - v) * (1 - Math.exp(-dt * 8));
        if (Math.abs(to - v) < 0.001) v = to;
        tube(c, { R: c.clientWidth * 0.235, lobe: 0, head: 0, arc: Math.min(v, 0.9995), one: tone(), spin: 0, power: 0.95 });
        return v !== to;
      },
    };
    all.push(me);
    new ResizeObserver(() => wake(me)).observe(c);
    return me;
  };
  // While something works the aurora is up. It leaves from the theme's light, goes
  // through the other four, and is back at its own when it goes out.
  const sky = (c, tone) => {
    let on = false, power = 0, speed = 0, time = 3, hue = 0;
    const me = {
      start() { on = true; hue = 0; wake(me); },
      stop() { on = false; wake(me); },
      step(dt) {
        const to = on ? 1 : 0, k = on ? 22 : 9;
        speed += (k * (to - power) - 2 * Math.sqrt(k) * speed) * dt;
        power = calm.matches ? to : power + speed * dt;
        time += dt;
        if (!calm.matches) hue += (on ? 1 : (Math.ceil(hue - 0.12) - hue) * 3) * dt;
        const show = Math.max(0, Math.min(1, power)), s = Math.min(devicePixelRatio || 1, 1.5);
        paint(c, SKY, Math.round(c.clientWidth * s), Math.round(c.clientHeight * s), (at) => { gl.uniform1f(at.hue, tone() + hue); gl.uniform1f(at.time, time); gl.uniform1f(at.power, show); });
        return on ? !calm.matches : show > 0.002;
      },
    };
    return me;
  };
  const again = () => all.forEach(wake);
  new MutationObserver(again).observe(root, { attributes: true, attributeFilter: ["data-theme"] });
  system.addEventListener("change", again);

  window.light = { scrub, loader, ring, sky, seen, again, calm };
}

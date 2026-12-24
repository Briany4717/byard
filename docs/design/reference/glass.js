// Liquid containers: the cards and frames of the page, in the glass of the
// name.
//
// The panes of a group share one distance field. They come in as a single drop
// that parts into its panes; under the pointer their edges swell, reach for the
// next pane and fuse with it, and let go when it leaves. The pointer carries the
// mark's five lights, and only the edges catch them: where the text is, a pane
// stays flat.
//
// One WebGL context draws every group and hands each its picture, so the page
// compiles one program. A group draws only while one of its springs moves, and
// only on screen. Without WebGL 2 the panes are plain surfaces from style.css.
//
// stories.js adds to it: more fields over the first one, and rays.

(() => {
  "use strict";
  const groups = [...document.querySelectorAll("[data-glass]")];
  const sheet = document.createElement("canvas");
  const gl = groups.length && sheet.getContext("webgl2", {
    alpha: true, premultipliedAlpha: true, antialias: false, depth: false, stencil: false,
  });
  if (!gl) return;

  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  const system = matchMedia("(prefers-color-scheme: dark)");
  const root = document.documentElement;
  const PAD = 44; // room around a group for its light, in pixels
  const MOST = 8; // panes in a group

  const LIGHT = [0x0a84ff, 0x00e36f, 0xffb800, 0xff2f4e, 0x8b2eff];

  const VERTEX = `#version 300 es
void main(){vec2 p=vec2((gl_VertexID<<1)&2,gl_VertexID&2);gl_Position=vec4(p*2.-1.,0.,1.);}`;

  // Distances are in CSS pixels, from the top left of the group's canvas.
  const FRAGMENT = `#version 300 es
precision highp float;
out vec4 o;
uniform vec2 res;             // the picture, in device pixels
uniform float scale,dark,heat,melt,full,alive; // full: how solid the body is; alive: how much its edge shines
uniform int many;
uniform vec4 box[${MOST}];    // centre, half size
uniform vec4 kind[${MOST}];   // corner, presence, tint, unused
uniform vec3 own[${MOST}];    // the light of each pane, in OKLab
uniform vec3 lab[5];
uniform vec2 at;              // the pointer
uniform vec3 body;

vec3 rgb(vec3 c){
  vec3 l=mat3(1.,1.,1.,.3963,-.1056,-.0895,.2158,-.0639,-1.2915)*c; l=l*l*l;
  c=mat3(4.0767,-1.2684,-.0042,-3.3077,2.6098,-.7034,.2310,-.3413,1.7076)*l;
  return pow(clamp(c,0.,1.),vec3(1./2.2));}

float one(int i,vec2 p){
  float r=min(kind[i].x,min(box[i].z,box[i].w));
  vec2 d=abs(p-box[i].xy)-box[i].zw+r;
  float k=r>min(box[i].z,box[i].w)-.5?2.:2.5; // a bead is round, a corner is softer than round
  float f=d.x>0.&&d.y>0.?pow(pow(d.x,k)+pow(d.y,k),1./k):max(d.x,d.y);
  return f-r+(1.-kind[i].y)*30.;}

float field(vec2 p){
  float k=7.+melt*46., d=1e4;
  for(int i=0;i<many;i++){
    float e=one(i,p), h=clamp(.5+.5*(d-e)/k,0.,1.);
    d=mix(d,e,h)-k*h*(1.-h);}
  return d;}

void main(){
  vec2 p=vec2(gl_FragCoord.x,res.y-gl_FragCoord.y)/scale;
  float k=7.+melt*46., d=1e4, tint=0.; vec3 mine=lab[0];
  for(int i=0;i<many;i++){
    float e=one(i,p), h=i==0?1.:clamp(.5+.5*(d-e)/k,0.,1.);
    d=i==0?e:mix(d,e,h)-k*h*(1.-h);
    float s=i==0?1.:smoothstep(0.,1.,h);
    mine=mix(mine,own[i],s); tint=mix(tint,kind[i].z,s);}
  if(d>42.){o=vec4(0);return;}

  vec3 color=rgb(mine), flat_=mix(body,color,tint);
  float solid=(dark>.5?.82:.9)*full;
  if(d<-26.){o=vec4(flat_*solid,solid);return;}

  vec2 e=vec2(.75,0.);
  vec2 n=vec2(field(p+e.xy)-field(p-e.xy),field(p+e.yx)-field(p-e.yx));
  n/=max(length(n),1e-4);
  float inside=clamp(.5-d*scale,0.,1.);
  float deep=1.-clamp(-d/22.,0.,1.), lens=deep*deep*deep;
  float line=smoothstep(1.6,.35,abs(d+.8));

  // At rest the light comes from the upper left and leaves by the lower right.
  // The glass is clear: only the corners that face the light split it.
  float in_=max(dot(n,vec2(-.55,-.835)),0.), out_=max(dot(n,vec2(.55,.835)),0.);
  float rest=mix(pow(in_,9.)+.6*pow(out_,11.),1.,alive);

  // The pointer's lights sit around it. The glass bends what it shows, so their
  // colours run along the edges.
  vec2 q=p-at+n*lens*64.; float turn=fract(atan(q.y,q.x)/6.28319+.25)*5.;
  int a=int(turn)%5; float f=turn-floor(turn);
  vec3 five=rgb(mix(lab[a],lab[(a+1)%5],f*f*(3.-2.*f)));
  float far=length(p-at), reach=.95*min(heat,1.2)*exp(-far*far/26000.);

  vec3 c=flat_; float w=solid;
  float own_=rest*(lens*.5+line);
  c=mix(c,color,min(own_,.95));
  c=mix(c,five,min(reach*(lens*.62+line),.96));
  // The thin bright line of cut glass.
  float hot=line*(dark>.5?.13+.30*in_*in_*in_+.16*out_*out_*out_+.3*reach:.6*in_*in_+.4*reach);
  hot+=lens*.05*in_*dark;
  c=mix(c,vec3(1.),hot);
  if(dark<.5)c*=1.-.13*line*(1.-rest)*(1.-min(reach,1.));
  w=mix(w,1.,min(lens+line,1.));
  vec4 pane=vec4(c*w,w)*inside;

  // What spills out of the edges.
  float x=max(d,0.), near=exp(-x/5.), away=exp(-x/15.);
  float s1=rest*(near*.26+away*.12), s2=reach*(near*.5+away*.34);
  float veil=min(s1+s2,.9)*smoothstep(42.,20.,x);
  vec3 spill=(color*s1+five*s2)/max(s1+s2,1e-4);
  if(dark<.5){spill=mix(spill,vec3(1.),.35); veil*=.8;}
  vec4 air=vec4(spill*veil,veil);
  if(dark<.5){float shade=.07*exp(-max(d-1.,0.)/9.)*max(n.y,.0); air=vec4(air.rgb,air.a+shade*(1.-air.a));}
  o=pane+air*(1.-inside);
  float grain=fract(sin(dot(gl_FragCoord.xy,vec2(12.9898,78.233)))*43758.5453)-.5;
  o=clamp(o+grain/255.*step(.004,o.a),0.,1.); o.rgb=min(o.rgb,o.a);
}`;

  // Five rays, white where they start. Each runs in its own lane down to its own
  // depth. In one lane they are one white beam, and the glass they leave opens it
  // into a fan of all five.
  const RAYS = `#version 300 es
precision highp float;
out vec4 o;
uniform vec2 res;
uniform float scale,dark,heat,power;
uniform vec2 at;              // the pointer
uniform float x[5],end[5];    // where each ray runs and how far down it gets
uniform float start,leave,fan; // where they start and come out, and how open the fan is
uniform vec3 lab[5];
vec3 rgb(vec3 c){
  vec3 l=mat3(1.,1.,1.,.3963,-.1056,-.0895,.2158,-.0639,-1.2915)*c; l=l*l*l;
  c=mat3(4.0767,-1.2684,-.0042,-3.3077,2.6098,-.7034,.2310,-.3413,1.7076)*l;
  return pow(clamp(c,0.,1.),vec3(1./2.2));}
float run(int i,float y){
  float s=x[i]-at.x, near=exp(-(y-at.y)*(y-at.y)/2600.-s*s/5200.);
  return x[i]+heat*near*s*.5;}
void main(){
  vec2 p=vec2(gl_FragCoord.x,res.y-gl_FragCoord.y)/scale, size=res/scale;
  if(p.y<start-40.){o=vec4(0);return;}
  vec3 sum=vec3(0); float all=0., thick=0., hot=0., mid=0.;
  for(int i=0;i<5;i++){
    float a=run(i,p.y), slope=run(i,p.y+1.)-a; mid+=a*.2;
    float d=abs(p.x-a)/sqrt(1.+slope*slope), stop=min(end[i],leave);
    d=length(vec2(d,max(p.y-stop,0.)+max(start-p.y,0.)));
    float w=exp(-d*d*.5)*1.6+exp(-d/5.)*.42+exp(-d/17.)*.11;
    // A ray that is caught flares where it stops.
    float q=length(p-vec2(x[i],end[i])); w+=.8*exp(-q*q/70.)*step(end[i],leave-1.)*step(start+8.,end[i]);
    sum+=lab[i]*w; all+=w; thick+=exp(-d*d/9.);
    float s=length(p-vec2(a,start)); hot=max(hot,exp(-s*s/14.)*1.2+exp(-d*d/5.)*exp(-max(p.y-start,0.)/20.));}
  vec3 c=rgb(sum/max(all,1e-4));
  float white=clamp(smoothstep(1.2,3.,thick)+hot,0.,1.);
  c=mix(c,vec3(1.),white*.94);
  float a=1.-exp(-(all*.95+hot)*power);

  // The fan: the lights side by side, brightest at the glass.
  float down=p.y-leave;
  if(down>-2.&&fan>.004){
    float u=(p.x-mid)/((down+26.)*1.55), t=clamp(u*.62+.5,0.,1.)*4.; int k=int(min(t,3.)); float f=t-float(k);
    vec3 five=rgb(mix(lab[k],lab[k+1],f*f*(3.-2.*f)));
    float streak=.80+.12*sin(u*23.+1.)*sin(u*9.)+.08*sin(u*61.);
    float open=smoothstep(1.,.55,abs(u))*streak*exp(-max(down,0.)/105.)*smoothstep(-2.,3.,down)*smoothstep(fan*260.,fan*260.-90.,down);
    float b=open*(dark>.5?1.:.85);
    five=mix(five,vec3(1.),(dark>.5?.55:.25)*exp(-max(down,0.)/14.)*open);
    c=mix(c*a,five,b); a=a+b*(1.-a); c/=max(a,1e-3); c=min(c,1.);}
  a*=smoothstep(size.y,size.y-30.,p.y)*smoothstep(0.,36.,p.x)*smoothstep(size.x,size.x-36.,p.x);
  a=max(a-.012,0.);
  float grain=fract(sin(dot(gl_FragCoord.xy,vec2(12.9898,78.233)))*43758.5453)-.5;
  o=clamp(vec4(c*a,a)+grain/255.*step(.004,a),0.,1.); o.rgb=min(o.rgb,o.a);
}`;

  // The lights are mixed in OKLab, so two of them never meet in grey.
  function oklab(hex) {
    const [r, g, b] = [hex >> 16, (hex >> 8) & 255, hex & 255].map((v) => (v / 255) ** 2.2);
    const l = Math.cbrt(0.4122 * r + 0.5363 * g + 0.0514 * b);
    const m = Math.cbrt(0.2119 * r + 0.6807 * g + 0.1074 * b);
    const s = Math.cbrt(0.0883 * r + 0.2817 * g + 0.63 * b);
    return [0.2105 * l + 0.7936 * m - 0.0041 * s, 1.978 * l - 2.4286 * m + 0.4506 * s, 0.0259 * l + 0.7828 * m - 0.8087 * s];
  }
  const LAB = LIGHT.map(oklab);

  // Springs: stiffness, damping ratio, and how near counts as there.
  const spring = (v, k, z, e = 0.02) => ({ v, t: v, d: 0, k, c: 2 * z * Math.sqrt(k), e });
  const jump = (s, v) => { s.v = s.t = v; s.d = 0; };
  function step(s, dt) {
    if (s.v === s.t && !s.d) return false;
    if (calm.matches) { jump(s, s.t); return true; }
    for (let left = dt; left > 0; left -= 0.004) {
      const h = Math.min(left, 0.004);
      s.d += (s.k * (s.t - s.v) - s.c * s.d) * h;
      s.v += s.d * h;
    }
    if (Math.abs(s.t - s.v) < s.e && Math.abs(s.d) < s.e * 20) jump(s, s.t);
    return true;
  }

  let at = null, rays = null, use = null, dark = true, frame = 0, last = 0;
  const drops = [];

  class Drop {
    constructor(el) {
      this.el = el;
      const inner = [...el.querySelectorAll("[data-pane]")].filter((p) => p.closest("[data-glass]") === el).slice(0, MOST);
      this.panes = (inner.length ? inner : [el]).map((p) => ({
        el: p, self: p === el, light: LAB[(+(p.dataset.pane || el.dataset.glass) || 1) - 1], tint: spring(+p.dataset.tint || 0, 90, 0.9, 0.002), keep: !!p.dataset.tint,
        // Where the pane is off its place, and how much of it there is.
        x: spring(0, 190, 0.62), y: spring(0, 190, 0.62), w: spring(0, 230, 0.6), h: spring(0, 230, 0.6), here: spring(1, 260, 1, 0.002),
        r: spring(-1, 190, 0.62), box: [0, 0, 0, 0], round: 22, wide: 0, tall: 0, // and what it stretches by at rest
      }));
      this.heat = spring(0, 150, 0.6, 0.002);
      this.melt = spring(0, 34, 0.95, 0.002);
      this.px = spring(0, 320, 0.8);
      this.py = spring(0, 320, 0.8);
      this.springs = [this.heat, this.melt, this.px, this.py, ...this.panes.flatMap((p) => [p.x, p.y, p.w, p.h, p.here, p.tint, p.r])];
      this.alive = +el.dataset.alive || 0; // how much the edge shines at rest
      this.before = null; // what sets the panes before each picture
      this.over = []; // what is drawn on top: functions of (this)
      this.canvas = document.createElement("canvas");
      this.canvas.className = "glass";
      this.canvas.setAttribute("aria-hidden", "true");
      this.pen = this.canvas.getContext("2d");
      el.append(this.canvas);
      this.seen = this.met = false;
      this.told = true; // a reference opens at rest
      if (!calm.matches && !this.told) this.gather();

      const watch = new ResizeObserver(() => this.measure());
      watch.observe(el);
      for (const p of this.panes) if (!p.self) watch.observe(p.el);
      new IntersectionObserver(([e]) => {
        this.seen = e.isIntersecting;
        if (this.seen) { this.draw(); this.wake(); }
      }, { rootMargin: "80px" }).observe(el);
      new IntersectionObserver(([e], self) => {
        if (!e.isIntersecting) return;
        self.disconnect();
        this.part();
      }, { rootMargin: "0px 0px -18% 0px" }).observe(el);
      this.listen();
      this.pictures = [...el.querySelectorAll(":scope > img")];
      const fit = new MutationObserver(() => this.fit());
      for (const i of this.pictures) {
        fit.observe(i, { attributes: true, attributeFilter: ["class"] });
        i.addEventListener("load", () => this.fit());
      }
    }

    // The place of each pane, from the layout: a pane's own transform is not in it.
    measure() {
      const w = this.el.offsetWidth, h = this.el.offsetHeight;
      if (!w || !h) return;
      this.wide = w + PAD * 2;
      this.tall = h + PAD * 2;
      const most = Math.min(devicePixelRatio || 1, 2);
      this.scale = Math.min(most, 4096 / Math.max(this.wide, this.tall));
      for (const p of this.panes) {
        const [x, y, a, b] = p.self ? [0, 0, w, h] : [p.el.offsetLeft, p.el.offsetTop, p.el.offsetWidth, p.el.offsetHeight];
        p.box = [PAD + x + a / 2, PAD + y + b / 2, a / 2, b / 2];
        p.round = parseFloat(getComputedStyle(p.el).borderTopLeftRadius) || 22;
        if (p.r.v < 0) jump(p.r, p.round); else { p.r.t = p.round; this.wake(); }
      }
      this.fit();
      if (!this.met && this.pulled) this.gather();
      this.draw();
    }

    // A pane around a picture is as large as the picture that shows, so it
    // stretches from one to the next.
    fit() {
      const shown = this.pictures && this.pictures.find((i) => i.classList.contains("on") && i.offsetWidth);
      if (!shown || !this.wide) return;
      const [p] = this.panes, first = !p.wide && !p.tall;
      p.wide = Math.min(0, shown.offsetWidth / 2 + 28 - p.box[2]);
      p.tall = Math.min(0, shown.offsetHeight / 2 + 28 - p.box[3]);
      if (first) { jump(p.w, p.wide); jump(p.h, p.tall); return this.draw(); }
      if (!this.met) return;
      p.w.t = p.wide;
      p.h.t = p.tall;
      this.wake();
    }

    // One drop: every pane leans to the middle and the field is loose.
    gather() {
      this.pulled = true;
      const mx = (this.wide || 0) / 2, my = (this.tall || 0) / 2;
      for (const p of this.panes) {
        const lean = (d) => Math.max(-46, Math.min(46, d * 0.16));
        jump(p.x, p.box[0] ? lean(mx - p.box[0]) : 0);
        jump(p.y, p.box[1] ? lean(my - p.box[1]) : 0);
        jump(p.w, p.wide - 14);
        jump(p.h, p.tall - 14);
      }
      jump(this.melt, 1);
    }
    part() {
      this.met = true;
      if (!this.pulled) return;
      this.panes.forEach((p, i) => setTimeout(() => {
        p.x.t = p.y.t = 0;
        p.w.t = p.wide;
        p.h.t = p.tall;
        this.wake();
      }, 60 + i * 70));
      this.melt.t = 0;
      this.wake();
    }

    // The group's box is measured once per visit, not on every move.
    listen() {
      let box = null, inside = false;
      const forget = () => { box = null; };
      addEventListener("scroll", forget, { passive: true });
      addEventListener("resize", forget, { passive: true });
      const come = (e) => {
        if (calm.matches) return;
        box = box || this.canvas.getBoundingClientRect();
        const x = e.clientX - box.left, y = e.clientY - box.top;
        // The light starts where the pointer comes in, not where it last was.
        if (!inside && this.heat.v < 0.05) { jump(this.px, x); jump(this.py, y); }
        inside = true;
        this.px.t = x;
        this.py.t = y;
        this.heat.t = e.buttons ? 1.5 : 1;
        this.wake();
      };
      const go = () => { inside = false; this.heat.t = 0; this.wake(); };
      for (const n of ["pointermove", "pointerdown", "pointerup"]) this.el.addEventListener(n, come, { passive: true });
      for (const n of ["pointerleave", "pointercancel"]) this.el.addEventListener(n, go);
    }

    wake() {
      this.live = true;
      if (!frame && !document.hidden) frame = requestAnimationFrame(tick);
    }
    step(dt) {
      let moving = false;
      for (const s of this.springs) moving = step(s, dt) || moving;
      return moving;
    }
    draw() {
      if (!at || !this.wide || !(this.seen || this.always)) return;
      if (this.before) this.before(this);
      const w = Math.round(this.wide * this.scale), h = Math.round(this.tall * this.scale);
      if (this.canvas.width !== w || this.canvas.height !== h) { this.canvas.width = w; this.canvas.height = h; }
      if (sheet.width < w || sheet.height < h) { sheet.width = Math.max(sheet.width, w); sheet.height = Math.max(sheet.height, h); }
      for (const p of this.panes) {
        if (p.self) continue;
        const here = Math.min(1, Math.max(0, p.here.v)), still = !p.x.v && !p.y.v;
        if (!p.fixed) p.el.style.transform = still ? "" : `translate(${p.x.v.toFixed(2)}px, ${p.y.v.toFixed(2)}px)`;
        if (!p.fixed) p.el.style.opacity = here === 1 ? "" : (here * here).toFixed(3);
      }
      this.w = w;
      this.h = h;
      gl.viewport(0, 0, w, h);
      gl.disable(gl.BLEND);
      this.field(this.panes, { heat: this.heat.v, melt: this.melt.v, alive: this.alive });
      gl.enable(gl.BLEND);
      for (const f of this.over) f(this);
      this.pen.globalCompositeOperation = "copy";
      this.pen.drawImage(sheet, 0, sheet.height - h, w, h, 0, 0, w, h);
    }

    // One field of panes, fused among themselves. A pane has a box and what it
    // is off by, or is free and has springs for its middle and its half sizes.
    field(panes, { heat = 0, melt = 0, full = 1, alive = 0 }) {
      if (!panes.length) return;
      const boxes = new Float32Array(MOST * 4), kinds = new Float32Array(MOST * 4), own = new Float32Array(MOST * 3);
      panes.forEach((p, i) => {
        const [x, y, a, b] = p.box || [0, 0, 0, 0];
        boxes.set([x + p.x.v, y + p.y.v, Math.max(1, a + p.w.v), Math.max(1, b + p.h.v)], i * 4);
        kinds.set([p.r ? p.r.v : p.round, Math.min(1, Math.max(0, p.here.v)), Math.max(0, p.tint.v) * (dark ? 0.3 : 0.24), 0], i * 4);
        own.set(p.hue ? p.hue.map((s) => s.v) : p.light, i * 3);
      });
      wear(at);
      gl.uniform2f(at.res, this.w, this.h);
      gl.uniform1f(at.scale, this.w / this.wide);
      gl.uniform1f(at.heat, Math.max(0, heat));
      gl.uniform1f(at.melt, Math.max(0, melt));
      gl.uniform1f(at.full, full);
      gl.uniform1f(at.alive, alive);
      gl.uniform2f(at.at, this.px.v, this.py.v);
      gl.uniform1i(at.many, panes.length);
      gl.uniform4fv(at.box, boxes);
      gl.uniform4fv(at.kind, kinds);
      gl.uniform3fv(at.own, own);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    }
    rays({ start, x, end, leave, fan, power }) {
      wear(rays);
      gl.uniform2f(rays.res, this.w, this.h);
      gl.uniform1f(rays.scale, this.w / this.wide);
      gl.uniform1f(rays.heat, Math.max(0, this.heat.v));
      gl.uniform1f(rays.power, power);
      gl.uniform2f(rays.at, this.px.v, this.py.v);
      gl.uniform1f(rays.start, start);
      gl.uniform1fv(rays.x, x);
      gl.uniform1fv(rays.end, end);
      gl.uniform1f(rays.fan, Math.max(0, fan));
      gl.uniform1f(rays.leave, leave);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    }
  }

  function tick(now) {
    frame = 0;
    const dt = Math.min(last ? (now - last) / 1000 : 0.016, 0.034);
    last = now;
    let any = false;
    for (const d of drops) {
      if (!d.live) continue;
      d.live = d.step(dt);
      d.draw();
      any = any || d.live;
    }
    if (any && !document.hidden) frame = requestAnimationFrame(tick); else last = 0;
  }

  const wear = (p) => { if (use !== p) { use = p; gl.useProgram(p.made); } };

  function colours() {
    dark = root.dataset.theme ? root.dataset.theme === "dark" : system.matches;
    const probe = document.createElement("i");
    probe.style.color = "var(--surface-1)";
    document.body.append(probe);
    const body = getComputedStyle(probe).color.match(/[\d.]+/g).slice(0, 3).map((v) => v / 255);
    probe.remove();
    for (const p of [at, rays]) {
      wear(p);
      gl.uniform1f(p.dark, dark ? 1 : 0);
      gl.uniform3fv(p.lab, LAB.flat());
      if (p.body) gl.uniform3fv(p.body, body);
    }
  }

  function build() {
    const both = [FRAGMENT, RAYS].map((source) => {
      const made = gl.createProgram();
      for (const [type, text] of [[gl.VERTEX_SHADER, VERTEX], [gl.FRAGMENT_SHADER, source]]) {
        const s = gl.createShader(type);
        gl.shaderSource(s, text);
        gl.compileShader(s);
        gl.attachShader(made, s);
      }
      gl.linkProgram(made);
      return made;
    });
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    // Compiling is left to the browser's own threads.
    const ext = gl.getExtension("KHR_parallel_shader_compile");
    const check = () => {
      if (ext && both.some((p) => !gl.getProgramParameter(p, ext.COMPLETION_STATUS_KHR))) { setTimeout(check, 16); return; }
      for (const p of both) if (!gl.getProgramParameter(p, gl.LINK_STATUS)) { console.warn(gl.getProgramInfoLog(p)); return; }
      use = null;
      [at, rays] = both.map((made) => {
        const map = { made };
        for (let i = gl.getProgramParameter(made, gl.ACTIVE_UNIFORMS); i--;) {
          const n = gl.getActiveUniform(made, i).name;
          map[n.replace("[0]", "")] = gl.getUniformLocation(made, n);
        }
        return map;
      });
      colours();
      root.classList.add("glassy");
      if (drops.length) drops.forEach((d) => d.draw());
      else for (const g of groups) drops.push(new Drop(g));
      window.glass = { drops, spring, jump, LAB };
      dispatchEvent(new Event("glass"));
    };
    check();
  }

  const recolour = () => { if (at) { colours(); drops.forEach((d) => d.draw()); } };
  system.addEventListener("change", recolour);
  new MutationObserver(recolour).observe(root, { attributes: true, attributeFilter: ["data-theme"] });
  document.addEventListener("visibilitychange", () => { if (!document.hidden) drops.forEach((d) => d.live && d.wake()); });
  sheet.addEventListener("webglcontextlost", (e) => { e.preventDefault(); at = null; root.classList.remove("glassy"); });
  sheet.addEventListener("webglcontextrestored", build);

  build();
})();

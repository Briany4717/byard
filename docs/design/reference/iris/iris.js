// Iris's redesign, working on the sample project of model.js.
{
  const { files, tokens, has, viewOf, walk, find, draw, code, paint, escape, E } = MODEL;
  const root = document.documentElement, app = document.getElementById("app"), review = document.getElementById("review");
  const $ = (q, el = app) => el.querySelector(q), $$ = (q, el = app) => [...el.querySelectorAll(q)];
  const ink = (n) => `<path d="${BYARD_ICONS[n][0]}"/>${BYARD_ICONS[n][1] ? `<path class="drop" d="${BYARD_ICONS[n][1]}"/>` : ""}`;
  const icon = (n, more = "") => `<svg class="i ${more}" viewBox="0 0 24 24" aria-hidden="true">${ink(n)}</svg>`;
  const ib = (what, name, label, extra = "") => `<button class="ib" data-do="${what}" aria-label="${label}" title="${label}" ${extra}>${icon(name)}</button>`;
  const base = (p) => p.split("/").pop();
  const wide = () => app.clientWidth;
  const isDark = () => (root.dataset.theme ? root.dataset.theme === "dark" : matchMedia("(prefers-color-scheme: dark)").matches);

  const parts = files[2], main = files[1];
  const S = {
    file: main, tabs: [main, parts], mode: "design", sel: null, cell: "", left: true, right: true, side: "design",
    schemes: null, zoom: 1, fit: true, pad: false, placing: null, run: "off", drawer: false, undo: [], redo: [], past: [], next: [],
    open: new Set(["root", "src", main.path, "view:Main"]), frame: 41, title: "Stockroom", problems: [], picking: false,
  };
  S.sel = main.views[0].root.id;

  const FILEICON = (p) => (p.endsWith(".byd") ? "file-byd" : p.endsWith(".rs") ? "file-rust" : "file-toml");
  const says = (e) => (e.attrs.say != null ? e.attrs.say : viewOf(e.kind) ? Object.values(e.attrs)[0] ?? "" : "");

  // ---- The window.
  function skeleton() {
    app.innerHTML = `
<header class="bar"><div>
  <button class="where" data-do="menu project" aria-haspopup="menu"><span class="aurora" id="mark" data-rest=".3"></span><b>stockroom</b>${icon("chevron-down")}</button>
  ${ib("left", "panel-left", "Project")}<span class="hist">${ib("back", "back", "Back", 'id="back"')}${ib("forward", "forward", "Forward", 'id="forward"')}</span></div>
  <button class="find" data-do="search">${icon("search")}<span>Find a view, a file or an action</span><kbd>⌘K</kbd></button>
  <div><span id="run"></span>${ib("right", "panel-right", "Attributes and live", 'id="right"')}${ib("settings", "gear", "Settings")}</div></header>
<div class="desk"><aside class="panel left" aria-label="Project"><div class="head"><h2>Project</h2>${ib("reveal", "pick", "Show the open file")}${ib("fold", "collapse", "Collapse all")}</div><div class="scroll tree" id="tree" role="tree" aria-label="Files, views and elements"></div></aside>
<section class="sheet" aria-label="Editor"><div class="tabs" id="tabs"></div><div class="work" id="work"></div><div id="drawer"></div></section>
<aside class="panel right" aria-label="Attributes and live"><div class="head" id="side"></div><div class="scroll" id="panel" style="display:flex;flex-direction:column"></div></aside></div>
<footer class="status" id="status"></footer>`;
    marks();
  }
  // Each `.aurora` on screen gets its mark; those with data-work go round.
  function marks(el = app) { for (const a of $$(".aurora", el)) aurora(a).work(a.id === "mark" ? busy() : "work" in a.dataset); }
  const busy = () => S.run === "building" || S.run === "connecting";

  function paintAll() { bar(); tree(); tabs(); work(); side(); status(); drawer(); }

  function bar() {
    const on = S.run === "on";
    $("#run").innerHTML = on ? `<button class="btn run" data-do="stop">${icon("stop")}<span class="t">Stop</span></button>`
      : busy() ? `<button class="btn run" data-do="stop" aria-label="Stop"><span class="t">${S.run === "building" ? "Building" : "Connecting"}</span>${icon("close")}</button>`
      : `<button class="btn run lit hand" data-do="run">${icon("run")}<span class="t">Run</span></button>`;
    $("#back").disabled = !S.past.length;
    $("#forward").disabled = !S.next.length;
    $("[data-do=left]").setAttribute("aria-pressed", S.left);
    $("#right").setAttribute("aria-pressed", S.right);
    $(".desk").classList.toggle("no-l", !S.left);
    $(".desk").classList.toggle("no-r", !S.right);
    aurora($("#mark")).work(busy());
  }

  // ---- The tree: files, the views each declares and the elements of a view.
  let rows = [];
  function tree() {
    rows = [];
    const add = (key, d, o) => rows.push({ key, d, ...o });
    add("root", 0, { cls: "root", ic: "project", name: "stockroom", note: "~/code", kids: true });
    if (S.open.has("root")) {
      add("src", 1, { ic: "folder", name: "src", kids: true });
      if (S.open.has("src")) for (const f of files.filter((f) => f.path.startsWith("src/"))) {
        add(f.path, 2, { cls: `file${f === S.file ? " open" : ""}`, ic: FILEICON(f.path), name: base(f.path), kids: !!f.views, dot: S.problems.some((p) => p.file === f), f });
        if (f.views && S.open.has(f.path)) for (const v of f.views) {
          const key = `view:${v.name}`;
          add(key, 3, { cls: "view", ic: "view", name: v.name, kids: true, f, v });
          if (S.open.has(key)) walk(v.root, (e, _, d) => add(e.id, 5 + d, { name: e.kind, note: says(e), f, v, e }));
        }
      }
      const t = files[4];
      add(t.path, 1, { cls: `file${t === S.file ? " open" : ""}`, ic: FILEICON(t.path), name: t.path, f: t });
    }
    const box = $("#tree"), at = rows.findIndex((r) => (S.sel ? r.key === S.sel : r.f === S.file && !r.v));
    box.innerHTML = rows.map((r, i) => `<button class="node ${r.cls || ""}" role="treeitem" data-row="${i}" style="--d:${r.d}" aria-level="${r.d + 1}" aria-selected="${i === at}" tabindex="${i === Math.max(at, 0) ? 0 : -1}" ${r.kids ? `aria-expanded="${S.open.has(r.key)}"` : ""}>${r.kids ? icon("chevron-right", "tw").replace("<svg", "<svg data-twist") : '<span class="tw" style="flex:none"></span>'}${r.ic ? icon(r.ic) : ""}<span>${escape(r.name)}</span>${r.note ? `<small>${escape(String(r.note).replace(/^"|"$/g, ""))}</small>` : ""}${r.dot ? '<i class="dot" title="Has a problem"></i>' : ""}</button>`).join("");
  }
  function press(i, twist) {
    const r = rows[i];
    if (!r) return;
    if (r.kids && (twist || !r.f)) { flip(r.key); return; }
    if (r.e) { go({ file: r.f, sel: r.e.id }); return; }
    if (r.v) { S.open.add(r.key); go({ file: r.f, sel: r.v.root.id, view: r.v.name }); return; }
    if (r.f) { if (r.kids) S.open.add(r.key); go({ file: r.f, sel: null }); }
  }
  function flip(key) { S.open.has(key) ? S.open.delete(key) : S.open.add(key); tree(); $(`[data-row="${rows.findIndex((r) => r.key === key)}"]`)?.focus(); }

  // Goes to a place, and remembers the one it left.
  function go(to, keep = true) {
    if (keep && (to.file !== S.file || to.sel !== S.sel)) { S.past.push({ file: S.file, sel: S.sel }); S.next = []; }
    const other = to.file !== S.file;
    S.file = to.file;
    S.sel = to.sel;
    if (!S.tabs.includes(to.file)) S.tabs.push(to.file);
    if (to.sel) { const f = find(to.sel); if (f) S.open.add(f.f.path).add(`view:${f.v.name}`); }
    if (S.side === "live" && to.sel && !S.picking && S.run !== "on") S.side = "design";
    if (wide() <= 760) S.left = false;
    bar(); tree(); side(); status();
    if (other) { tabs(); work(); } else { codeOn(); chosen(); }
    const group = to.view && $(`[data-group="${to.view}"]`);
    if (group) group.scrollIntoView({ block: "start", behavior: "smooth" });
    $(".node[aria-selected=true]")?.scrollIntoView({ block: "nearest" });
  }

  // ---- Tabs and mode.
  const MODES = [["design", "Design"], ["split", "Split"], ["code", "Code"]];
  function tabs() {
    const only = !S.file.views, at = only ? 2 : MODES.findIndex(([m]) => m === S.mode);
    $("#tabs").innerHTML = `<div role="tablist" aria-label="Open files" style="display:flex;gap:2px;overflow-x:auto;scrollbar-width:none">${S.tabs.map((f, i) => `<div class="tab" role="tab" tabindex="0" data-tab="${i}" aria-selected="${f === S.file}">${base(f.path)}<u data-shut="${i}" role="button" aria-label="Close ${base(f.path)}">${icon("close")}</u></div>`).join("")}</div><span class="gap"></span>
${only ? "" : `${ib("undo", "undo", "Undo", S.undo.length ? "" : "disabled")}${ib("redo", "redo", "Redo", S.redo.length ? "" : "disabled")}<div class="seg mode" style="--n:3;--at:${at};margin-left:6px" role="group" aria-label="Editor mode">${MODES.map(([m, t]) => `<button data-mode="${m}" aria-pressed="${m === S.mode}" aria-label="${t}">${icon(m)}<span>${t}</span></button>`).join("")}</div>`}`;
    $(".tab[aria-selected=true]")?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }

  // ---- Code and canvas.
  function work() {
    const box = $("#work"), both = S.file.views && S.mode === "split", see = S.file.views && S.mode !== "code";
    box.classList.toggle("both", both);
    box.innerHTML = (!see || both ? '<div class="code" id="code" role="region" aria-label="Code" tabindex="0"></div>' : "")
      + (see ? `<div class="stage"><div class="canvas" id="canvas" tabindex="0" role="region" aria-label="Previews"></div>${floats()}</div>` : "");
    text();
    canvas();
  }
  function text() {
    const box = $("#code");
    if (!box) return;
    const mine = new Set();
    if (S.sel) mine.add(S.sel);
    box.innerHTML = code(S.file).map((l, i) => `<div class="ln" data-line="${i}" ${l.el ? `data-of="${l.el}"` : ""}><i>${i + 1}</i><span>${paint(l.text, S.file.path) || " "}</span></div>`).join("");
    codeOn();
  }
  function codeOn() {
    const box = $("#code");
    if (!box) return;
    for (const l of $$(".ln", box)) l.classList.toggle("on", !!S.sel && l.dataset.of === S.sel);
    const l = $(".ln.on", box);
    if (l) { const top = l.offsetTop - box.offsetTop; if (top < box.scrollTop + 20 || top > box.scrollTop + box.clientHeight - 60) box.scrollTop = top - box.clientHeight / 3; }
  }

  const schemes = () => S.schemes || [isDark() ? "dark" : "light"];
  // A preview wider than the canvas is drawn smaller, until its own size is asked for.
  const zoomOf = (p) => { const b = $("#canvas"), s = b && getComputedStyle(b), room = b ? b.clientWidth - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight) : 1e4; return S.fit ? Math.min(S.zoom, Math.floor((room / p.size[0]) * 100) / 100) : S.zoom; };
  const shot = (p, scheme) => `<div class="shot" data-preview="${p.name}" data-key="${p.name}/${scheme}" style="width:${p.size[0]}px;height:${p.size[1]}px;background:${tokens[scheme].paper};color-scheme:${scheme};--zoom:${zoomOf(p)}">${draw({ ...viewOf(p.view).v.root }, p.args, scheme)}</div>`;
  function canvas() {
    const box = $("#canvas");
    if (!box) return;
    const top = box.scrollTop;
    box.className = `canvas${S.pad ? " pad" : ""}${S.placing ? " arm" : ""}`;
    box.innerHTML = S.file.views.map((v) => {
      const mine = S.file.previews.filter((p) => p.view === v.name);
      return `<div class="of" data-group="${v.name}"><h3>${v.name}</h3><p>${v.note}</p></div><div class="cells">${mine.map((p) => schemes().map((s) => {
        const bad = S.problems.some((b) => b.preview === p);
        return `<div class="cell"><div class="cap"><b>${p.name}</b><span>${p.size.join(" × ")}</span>${zoomOf(p) < S.zoom ? `<span>at ${Math.round(zoomOf(p) * 100)}%</span>` : ""}${schemes().length > 1 ? `<span>${s}</span>` : ""}${bad ? `<em>${icon("warning")}Cut</em>` : ""}</div>${shot(p, s)}</div>`;
      }).join("")).join("") || `<button class="btn" data-preview-for="${v.name}">${icon("plus")}Add a preview</button>`}</div>`;
    }).join("") + '<div id="over"></div>';
    for (const p of S.problems) for (const el of $$(`[data-preview="${p.preview.name}"] [data-el="${p.el}"]`, box)) if (el.scrollWidth > el.clientWidth + 1) el.classList.add("cut");
    box.scrollTop = top;
    chosen();
  }
  function floats() {
    const kinds = ["Row", "Column", "Box", "Text", "Button"], both = schemes();
    return `<div class="float add" role="toolbar" aria-label="Add an element"><button class="few" data-do="menu add" aria-haspopup="menu">${icon("plus")}Add</button>${icon("plus")}${kinds.map((k) => `<button data-place="${k}" aria-pressed="${S.placing === k}">${k}</button>`).join("")}<button data-do="menu views" aria-haspopup="menu">Views${icon("chevron-down")}</button></div>
<div class="float view" role="toolbar" aria-label="Previews">${["light", "dark"].map((s) => `<button data-scheme="${s}" aria-pressed="${both.includes(s)}">${s === "light" ? "Light" : "Dark"}</button>`).join("")}<span class="z" style="display:contents"><hr>${ib("pad", "sides", "Show padding and gaps", `aria-pressed="${S.pad}"`)}<button data-do="out" aria-label="Zoom out">${icon("zoom-out")}</button><button data-do="actual" title="${S.fit ? "Show them at their own size" : "Fit them to the canvas"}">${Math.round(S.zoom * 100)}%</button><button data-do="in" aria-label="Zoom in">${icon("zoom-in")}</button></span></div>`;
  }
  function refloat() { $$(".float").forEach((f) => f.remove()); $(".stage")?.insertAdjacentHTML("beforeend", floats()); }

  // What is chosen: an outline in every preview, and handles in the one touched.
  function chosen() {
    const box = $("#canvas"), over = $("#over");
    if (!box) return;
    for (const el of $$(".sel", box)) el.classList.remove("sel");
    over.innerHTML = "";
    const f = S.sel && find(S.sel);
    if (!f) return;
    const all = $$(`[data-el="${S.sel}"]`, box);
    for (const el of all) el.classList.add("sel");
    const el = all.find((x) => x.closest(".shot").dataset.key === S.cell) || all[0];
    if (!el) return;
    const a = f.e.attrs, from = box.getBoundingClientRect(), r = el.getBoundingClientRect(), z = +getComputedStyle(el.closest(".shot")).getPropertyValue("--zoom");
    S.scale = z;
    const x = r.left - from.left + box.scrollLeft, y = r.top - from.top + box.scrollTop;
    const px = (a.px || 0) * z, py = (a.py || 0) * z;
    let html = `<div class="pads" style="left:${x}px;top:${y}px;width:${r.width}px;height:${r.height}px;border-width:${py}px ${px}px"></div>`;
    const grip = (what, dir, gx, gy, label) => `<div class="grip ${dir}" data-grip="${what}" title="${label}" style="left:${gx}px;top:${gy}px"></div>`;
    if (has[f.e.kind]) {
      html += grip("px", "h", x + Math.max(px, 1), y + r.height / 2, "Padding, left and right") + grip("py", "v", x + r.width / 2, y + Math.max(py, 1), "Padding, top and bottom");
      const kids = [...el.children];
      if (kids.length > 1) {
        const k = kids[0].getBoundingClientRect(), row = f.e.kind === "Row", g = ((a.gap || 0) * z) / 2;
        html += row ? grip("gap", "h", k.right - from.left + box.scrollLeft + g, y + r.height - 1, "Gap") : grip("gap", "v", x + r.width - 1, k.bottom - from.top + box.scrollTop + g, "Gap");
      }
    }
    over.innerHTML = html;
  }

  // ---- Edits. Every one is a step of undo, and shows in the previews and in the code at once.
  const roots = () => files.flatMap((f) => (f.views || []).map((v) => v));
  const keep = () => roots().map((v) => structuredClone(v.root));
  function step() { S.undo.push({ roots: keep(), sel: S.sel }); S.redo = []; if (S.undo.length > 60) S.undo.shift(); }
  function back(from, to) {
    const was = from.pop();
    if (!was) return;
    $(".say")?.remove();
    to.push({ roots: keep(), sel: S.sel });
    roots().forEach((v, i) => { v.root = was.roots[i]; });
    S.sel = was.sel;
    changed(true);
  }
  function changed(whole) {
    check();
    canvas(); text(); tree(); status(); drawer();
    if (whole) { side(); tabs(); }
    else { const u = $("[data-do=undo]"), r = $("[data-do=redo]"); if (u) { u.disabled = !S.undo.length; r.disabled = !S.redo.length; } }
  }
  function put(e, name, v) { if (v === undefined || v === "") delete e.attrs[name]; else e.attrs[name] = v; }

  // Text that its box cuts, found by drawing every preview out of sight.
  const bench = document.createElement("div");
  bench.style.cssText = "position:fixed;left:-9999px;top:0;visibility:hidden";
  document.body.append(bench);
  function check() {
    S.problems = [];
    for (const f of files) for (const p of f.previews || []) {
      bench.innerHTML = `<div style="width:${p.size[0]}px;display:flex;flex-direction:column">${draw({ ...viewOf(p.view).v.root }, p.args, "light")}</div>`;
      for (const el of $$("[data-say]", bench)) if (el.scrollWidth > el.clientWidth + 1) S.problems.push({ file: f, preview: p, el: el.dataset.el, text: el.textContent });
    }
    bench.innerHTML = "";
  }

  // ---- The right side.
  function side() {
    const live = S.side === "live";
    $("#side").innerHTML = `<div class="seg" style="--n:2;--at:${live ? 1 : 0}" role="group" aria-label="What this side shows"><button data-side="design" aria-pressed="${!live}">Attributes</button><button data-side="live" aria-pressed="${live}">${S.run === "on" ? '<i class="live-dot"></i>' : ""}Live</button></div>`;
    $("#panel").innerHTML = live ? liveSide() : attrSide();
    marks($("#panel"));
  }

  const num = (e, n, label, max = 200) => `<div class="f"><label class="drag" for="f-${n}" data-drag="${n}">${label}</label><div><span class="in"><input id="f-${n}" data-num="${n}" data-max="${max}" inputmode="numeric" autocomplete="off" value="${e.attrs[n] ?? 0}"></span></div></div>`;
  const tone = (e, n, label) => `<div class="f"><label for="f-${n}">${label}</label><div><span class="in"><i class="swatch" style="background:${tokens[isDark() ? "dark" : "light"][e.attrs[n]] || "transparent"}"></i><select id="f-${n}" data-pick="${n}">${Object.keys(tokens.light).map((t) => `<option ${t === e.attrs[n] ? "selected" : ""}>${t}</option>`).join("")}</select>${icon("chevron-down")}</span></div></div>`;
  const segs = (n, label, now, all) => `<div class="f"><span>${label}</span><div><div class="seg" style="--n:${all.length};--at:${Math.max(0, all.findIndex(([v]) => v === now))}" role="group" aria-label="${label}">${all.map(([v, t]) => `<button data-set="${n}" data-to="${v}" aria-pressed="${v === now}">${t}</button>`).join("")}</div></div></div>`;
  const UNSET = {
    box: [["gap", "gap", 8], ["px", "padding", 12], ["radius", "radius", 12], ["bg", "bg", "card"], ["border", "border", "ink2"], ["align", "align", "center"], ["justify", "justify", "between"], ["width", "width", 120], ["height", "height", 40], ["opacity", "opacity", 0.8], ["grow", "grow", 1]],
    text: [["size", "size", 16], ["weight", "weight", "medium"], ["color", "color", "ink"], ["wrap", "wrap", false], ["opacity", "opacity", 0.8], ["grow", "grow", 1]],
  };

  function attrSide() {
    const f = S.sel && find(S.sel);
    if (!f) return `<div class="empty"><b>Nothing chosen</b><p>Press an element in a preview, a line of the code or a name in the project.</p></div>`;
    const { e, up, v } = f, a = e.attrs, other = viewOf(e.kind), box = has[e.kind];
    const out = [`<div class="who"><h2>${e.kind}<small>in ${v.name}, ${base(f.f.path)}</small></h2>${ib("up", "arrow-up", "Choose the element around it", up ? "" : "disabled")}${ib("menu element", "more", "More", 'aria-haspopup="menu"')}</div>`];
    if (other) {
      out.push(`<div class="group">${other.v.params.map(([n]) => `<div class="f"><label for="f-${n}">${n}</label><div><span class="in"><input id="f-${n}" data-expr="${n}" autocomplete="off" value="${escape(a[n] ?? "")}"></span></div></div>`).join("") || `<p style="color:var(--ink-2);padding:4px 0 8px">${e.kind} takes no values.</p>`}</div><div class="acts"><button class="btn" data-into="${e.kind}">${icon("view")}Go into ${e.kind}</button></div>`);
      return out.join("");
    }
    if (a.say != null) out.push(`<div class="group"><div class="f"><label for="f-say">Text</label><div><span class="in"><input id="f-say" data-expr="say" autocomplete="off" value="${escape(a.say)}"></span></div></div></div>`);
    if (box) {
      const lay = [];
      if (e.kind !== "Box") lay.push(segs("kind", "Direction", e.kind, [["Row", "Row"], ["Column", "Column"]]));
      if (a.gap != null) lay.push(num(e, "gap", "Gap", 64));
      if (a.px != null || a.py != null) lay.push(num(e, "px", "Sides", 64), num(e, "py", "Top, bottom", 64));
      if (a.align) lay.push(segs("align", "Align", a.align, [["start", "Start"], ["center", "Center"], ["end", "End"]]));
      if (a.justify) lay.push(segs("justify", "Justify", a.justify, [["start", "Start"], ["center", "Center"], ["between", "Apart"]]));
      out.push(`<div class="group"><h3>Layout</h3>${lay.join("")}</div>`);
    } else if (a.size != null || a.weight || a.color) {
      out.push(`<div class="group"><h3>Type</h3>${a.size != null ? num(e, "size", "Size", 96) : ""}${a.weight ? segs("weight", "Weight", a.weight, [["regular", "400"], ["medium", "500"], ["semibold", "600"], ["bold", "700"]]) : ""}${a.color ? tone(e, "color", "Colour") : ""}</div>`);
    }
    const look = [];
    if (a.bg) look.push(tone(e, "bg", "Fill"));
    if (a.border) look.push(tone(e, "border", "Border"));
    if (a.radius != null) look.push(num(e, "radius", "Radius", 64));
    if (a.width != null) look.push(num(e, "width", "Width", 900));
    if (a.height != null) look.push(num(e, "height", "Height", 900));
    if (a.wrap != null) look.push(segs("wrap", "Long text", String(a.wrap), [["false", "Cut"], ["true", "Wrap"]]));
    if (a.grow != null) look.push(num(e, "grow", "Grow", 12));
    if (a.opacity != null) look.push(num(e, "opacity", "Opacity", 1));
    if (look.length) out.push(`<div class="group"><h3>${box ? "Look and size" : "Fit"}</h3>${look.join("")}</div>`);
    const left = UNSET[box ? "box" : "text"].filter(([n]) => a[n] == null && !(n === "px" && a.py != null));
    if (left.length) out.push(`<div class="group"><button class="more" data-do="unset" aria-expanded="${!!S.unset}">${icon(S.unset ? "chevron-down" : "chevron-right")}Add an attribute</button>${S.unset ? `<div class="unset">${left.map(([n, t]) => `<button data-add="${n}">${t}</button>`).join("")}</div>` : ""}</div>`);
    return out.join("");
  }

  // ---- The running app.
  const FRAMES = Array.from({ length: 48 }, (_, i) => {
    const wave = Math.abs(Math.sin(i * 1.7) * 0.7 + Math.sin(i * 0.61) * 0.5), ms = i === 30 ? 9.4 : i === 31 ? 5.2 : 1.5 + wave * 1.3;
    const share = i === 30 ? [0.16, 0.58, 0.12] : [0.24, 0.17, 0.27], part = share.map((s) => Math.round(ms * s * 10) / 10), all = Math.round(ms * 10) / 10;
    return { ms: all, part: [...part, Math.round((all - part.reduce((x, y) => x + y)) * 10) / 10] };
  });
  const BUDGET = 8.3, TOP = 10;
  const CALLS = [["Stock.products()", "3 products", "4.1 ms"], ["Stock.take(2, 1)", "6", "1.3 ms"], ["Stock.take(9, 1)", "Error: no product 9", "0.2 ms"]];
  function liveSide() {
    if (busy()) return `<div class="empty"><span class="aurora" data-work></span><b>${S.run === "building" ? "Building stockroom" : "Connecting"}</b><p>${S.run === "building" ? "Its Rust half has changed." : "Waiting for its first frame."}</p></div>`;
    if (S.run !== "on") return `<div class="empty"><b>stockroom is not running</b><p>Run it to see its frames, its calls and its state here.</p><button class="btn lit hand" data-do="run">${icon("run")}Run</button></div>
<div class="group"><h3>Running now</h3><button class="item" data-do="attach" style="margin:0 -14px;width:calc(100% + 28px)"><i class="live-dot"></i><span><b>badge</b><small>~/code/badge</small></span>Attach</button></div>`;
    const m = files[1].previews[0], z = 256 / m.size[0], fr = FRAMES[S.frame];
    return `<div class="who"><h2>stockroom<small>Window 528 × 420, Byard 0.2.0</small></h2>${ib("aim", "pick", S.picking ? "Stop picking" : "Pick an element in the app", `aria-pressed="${S.picking}"`)}</div>
<div class="group" style="padding-top:6px"><div class="shot" id="mini" style="width:${m.size[0]}px;height:${m.size[1]}px;--zoom:${z};border-radius:20px;background:${tokens[isDark() ? "dark" : "light"].paper}">${mini()}</div>
<h3 style="margin-top:8px">State of Main</h3><div class="f"><label for="f-title">title</label><div><span class="in"><input id="f-title" data-state="title" autocomplete="off" value="${escape(S.title)}"></span></div></div></div>
<div class="group"><h3>Frames</h3><div id="frame">${frame()}</div><div class="bars" style="border-top:0"><span style="position:absolute;inset:auto 0 ${(BUDGET / TOP) * 100}%;border-top:1px dashed var(--ink-3);opacity:.6"></span>${FRAMES.map((x, i) => `<button data-frame="${i}" aria-pressed="${i === S.frame}" aria-label="${x.ms} ms" tabindex="${i === S.frame ? 0 : -1}" class="${x.ms > BUDGET ? "over" : ""}"><i style="--h:${(x.ms / TOP) * 100}%"></i></button>`).join("")}</div></div>
<div class="group"><h3>Calls to Rust</h3>${CALLS.map(([c, r, t], i) => `<div class="call"><span>${c}</span><time>${t}</time><small ${i === 2 ? 'style="color:var(--bad)"' : ""}>${r}</small></div>`).join("")}</div>`;
  }
  const mini = () => draw(viewOf("Main").v.root, { title: S.title }, isDark() ? "dark" : "light");
  function frame() {
    const f = FRAMES[S.frame], names = ["Layout", "Text", "Lists for the GPU", "GPU"];
    return `<div class="fig"><b>${f.ms.toFixed(1)} ms</b><span>${f.ms > BUDGET ? "over the" : "of the"} 8.3 a frame has</span></div><div class="parts">${names.map((n, i) => `<span>${n}</span><b>${f.part[i].toFixed(1)}</b>`).join("")}</div>`;
  }

  let timers = [];
  const later = (fn, ms) => timers.push(setTimeout(fn, ms));
  function run() {
    timers.forEach(clearTimeout); timers = [];
    Object.assign(S, { run: "building", side: "live", right: true });
    bar(); side(); status();
    later(() => { S.run = "connecting"; bar(); side(); status(); }, 4400);
    later(() => { S.run = "on"; bar(); side(); status(); }, 6500);
  }
  function stop() { timers.forEach(clearTimeout); timers = []; S.run = "off"; S.picking = false; bar(); side(); status(); }

  // ---- The status bar and the problems.
  function status() {
    const f = S.sel && find(S.sel), path = [`<button data-row-of="${S.file.path}">${base(S.file.path)}</button>`], n = S.problems.length;
    if (f) {
      const chain = [];
      walk(f.v.root, (e, up) => { e.up = up; });
      for (let e = f.e; e; e = e.up) chain.unshift(e);
      walk(f.v.root, (e) => { delete e.up; });
      path.push(`<button data-choose="${f.v.root.id}">${f.v.name}</button>`, ...chain.slice(wide() < 760 ? -1 : -3).map((e) => `<button data-choose="${e.id}">${e.kind}</button>`));
    }
    const lines = code(S.file), line = S.sel ? lines.findIndex((l) => l.el === S.sel) + 1 : 1;
    $("#status").innerHTML = `${path.join('<span aria-hidden="true">/</span>')}<span class="gap"></span>${busy() ? `<span>${S.run === "building" ? "Building stockroom" : "Connecting to stockroom"}</span>` : ""}
<button data-do="problems" aria-expanded="${S.drawer}" class="${n ? "care" : ""}">${icon(n ? "warning" : "check")}${n ? `${n} problem${n > 1 ? "s" : ""}` : "No problems"}</button><button class="opt" data-do="editor">${icon("link")}VS Code</button><span class="opt">Line ${line}</span>`;
  }
  function drawer() {
    $("#drawer").innerHTML = !S.drawer ? "" : `<div class="drawer"><div class="head"><h2>Problems</h2>${ib("problems", "close", "Close the problems")}</div>${S.problems.map((p, i) => `<div class="prob" style="padding-block:0">${icon("warning")}<span><button data-problem="${i}" style="padding:8px 0;width:100%">“${escape(p.text)}” is cut in the preview “${p.preview.name}”</button></span><small>${base(p.file.path)}</small><button class="btn" style="height:28px;padding:0 12px" data-fix="${i}">Let it wrap</button></div>`).join("") || '<p style="padding:4px 10px 12px;color:var(--ink-2)">Every preview draws what it is given.</p>'}</div>`;
  }

  // ---- What is said once, and can be taken back.
  let saying = 0;
  function say(what, undo) {
    $(".say")?.remove();
    app.insertAdjacentHTML("beforeend", `<div class="say" role="status" style="${undo ? "" : "padding-right:18px"}"><span>${what}</span>${undo ? '<button data-do="undo">Undo</button>' : ""}</div>`);
    clearTimeout(saying);
    saying = setTimeout(() => $(".say")?.remove(), 5000);
  }

  // ---- Elements: place, wrap, copy, delete.
  const NEW = {
    Row: () => E("Row", { gap: 8 }, [E("Text", { say: '"One"', size: 14, color: "ink" }), E("Text", { say: '"Two"', size: 14, color: "ink" })]),
    Column: () => E("Column", { gap: 4 }, [E("Text", { say: '"One"', size: 14, color: "ink" }), E("Text", { say: '"Two"', size: 14, color: "ink" })]),
    Box: () => E("Box", { width: 32, height: 32, radius: 10, bg: "greenSoft" }),
    Text: () => E("Text", { say: '"New text"', size: 14, color: "ink" }),
    Button: () => E("Button", { say: '"Take one"', px: 14, py: 6, radius: 14, bg: "greenSoft", color: "green" }),
  };
  function make(kind) {
    if (NEW[kind]) return NEW[kind]();
    const v = viewOf(kind).v, a = {};
    for (const [n, t] of v.params) a[n] = t === "Int" ? "12" : `"${n[0].toUpperCase()}${n.slice(1)}"`;
    return E(kind, a);
  }
  // A view cannot be drawn inside itself.
  const uses = (view, name) => { let yes = view === name; walk(viewOf(view).v.root, (e) => { if (!yes && viewOf(e.kind)) yes = uses(e.kind, name); }); return yes; };
  function place(id) {
    const f = find(id);
    if (!f) return;
    if (viewOf(S.placing) && uses(S.placing, f.v.name)) { say(`${S.placing} draws ${f.v.name}, so it cannot go inside it.`); S.placing = null; canvas(); refloat(); return; }
    step();
    const e = make(S.placing);
    if (has[f.e.kind]) f.e.kids.push(e); else if (f.up) f.up.kids.splice(f.up.kids.indexOf(f.e) + 1, 0, e);
    S.placing = null;
    S.sel = e.id;
    changed(true);
    refloat();
  }
  function remove() {
    const f = S.sel && find(S.sel);
    if (!f || !f.up) return;
    step();
    f.up.kids.splice(f.up.kids.indexOf(f.e), 1);
    S.sel = f.up.id;
    changed(true);
    say(`${f.e.kind} deleted`, true);
  }
  function wrap(kind) {
    const f = find(S.sel);
    step();
    const e = E(kind, { gap: 8 }, [f.e]);
    if (f.up) f.up.kids[f.up.kids.indexOf(f.e)] = e; else f.v.root = e;
    S.sel = e.id;
    changed(true);
  }
  function twice() {
    const f = S.sel && find(S.sel);
    if (!f || !f.up) return;
    step();
    const copy = (e) => E(e.kind, { ...e.attrs }, e.kids.map(copy)), e = copy(f.e);
    f.up.kids.splice(f.up.kids.indexOf(f.e) + 1, 0, e);
    S.sel = e.id;
    changed(true);
  }

  // ---- Menus.
  function menu(which, by) {
    const was = $(".menu");
    shut();
    if (was?.dataset.menu === which) return;
    const f = S.sel && find(S.sel);
    const items = {
      project: `<button data-do="start">${icon("folder")}<span>Open another project</span><kbd>⌘O</kbd></button><button data-do="opening">${icon("refresh")}<span>Open it again</span></button><button data-do="check">${icon("check")}<span>Check the project</span></button><button data-do="settings">${icon("gear")}<span>Settings</span><kbd>⌘,</kbd></button>`,
      add: `<h4>Place in a preview</h4>${["Row", "Column", "Box", "Text", "Button"].map((k) => `<button data-place="${k}">${icon("element")}<span>${k}</span></button>`).join("")}${roots().filter((v) => v.name !== "Main").map((v) => `<button data-place="${v.name}">${icon("view")}<span>${v.name}</span></button>`).join("")}`,
      views: `<h4>Place in a preview</h4>${roots().filter((v) => v.name !== "Main").map((v) => `<button data-place="${v.name}">${icon("view")}<span>${v.name}</span></button>`).join("")}`,
      element: f ? `<button data-do="twice" ${f.up ? "" : "disabled"}>${icon("duplicate")}<span>Duplicate</span><kbd>⌘D</kbd></button><button data-wrap="Row">${icon("wrap")}<span>Wrap in a row</span></button><button data-wrap="Column">${icon("wrap")}<span>Wrap in a column</span></button><button data-do="tocode">${icon("code")}<span>Show it in the code</span></button><button data-do="remove" ${f.up ? "" : "disabled"}>${icon("delete")}<span>Delete</span><kbd>⌫</kbd></button>` : "",
    }[which];
    app.insertAdjacentHTML("beforeend", `<div class="menu" data-menu="${which}" role="menu">${items}</div>`);
    const m = $(".menu"), a = app.getBoundingClientRect(), r = by.getBoundingClientRect();
    m.style.left = `${Math.max(8, Math.min(r.left - a.left, a.width - m.offsetWidth - 8))}px`;
    m.style.top = `${r.bottom - a.top + 6 + m.offsetHeight > a.height ? r.top - a.top - m.offsetHeight - 8 : r.bottom - a.top + 6}px`;
    $("button", m)?.focus({ preventScroll: true });
  }
  function shut() { $(".menu")?.remove(); $(".veil")?.remove(); }

  // ---- Search: files, views, previews, tokens and actions by a few letters.
  const ACTIONS = [["Run stockroom", "run", "run"], ["Show the previews in both schemes", "design", "both"], ["Show padding and gaps", "sides", "pad"], ["Show the problems", "warning", "problems"], ["Settings", "gear", "settings"], ["Undo", "undo", "undo"], ["Open another project", "folder", "start"]];
  const KINDS = ["All", "Views", "Files", "Previews", "Tokens", "Actions"];
  const all = () => [
    ...files.flatMap((f) => (f.views || []).map((v) => ({ kind: "Views", name: v.name, note: f.path, ic: "view", run: () => go({ file: f, sel: v.root.id, view: v.name }) }))),
    ...files.map((f) => ({ kind: "Files", name: base(f.path), note: f.path, ic: FILEICON(f.path), run: () => go({ file: f, sel: null }) })),
    ...files.flatMap((f) => (f.previews || []).filter((p) => !p.made).map((p) => ({ kind: "Previews", name: p.name, note: p.view, ic: "design", run: () => go({ file: f, sel: viewOf(p.view).v.root.id, view: p.view }) }))),
    ...Object.keys(tokens.light).map((t) => ({ kind: "Tokens", name: t, note: tokens[isDark() ? "dark" : "light"][t], hex: tokens[isDark() ? "dark" : "light"][t], run: () => go({ file: files[4], sel: null }) })),
    ...ACTIONS.map(([name, ic, d]) => ({ kind: "Actions", name, ic, note: "", run: () => act(d) })),
  ];
  function match(name, q) {
    let at = 0, out = "", score = 0, lastHit = -2;
    for (let i = 0; i < name.length; i++) {
      if (at < q.length && name[i].toLowerCase() === q[at].toLowerCase()) { out += `<b>${escape(name[i])}</b>`; score += lastHit === i - 1 ? 4 : /[A-Z]/.test(name[i]) || !i ? 3 : 1; lastHit = i; at++; } else out += escape(name[i]);
    }
    return at === q.length ? { out: out.replaceAll("</b><b>", ""), score: score - name.length / 40 } : null;
  }
  let hits = [], hit = 0, kind = 0;
  function search() {
    shut();
    kind = 0;
    app.insertAdjacentHTML("beforeend", `<div class="veil"><div class="pop" role="dialog" aria-label="Find"><label class="ask">${icon("search")}<input placeholder="Find in stockroom" aria-label="Find in stockroom" autocomplete="off" spellcheck="false"><kbd>esc</kbd></label><div class="kinds">${KINDS.map((k, i) => `<button data-kind="${i}" aria-pressed="${!i}">${k}</button>`).join("")}</div><div class="hits" role="listbox"></div></div></div>`);
    $(".ask input").focus();
    results();
  }
  function results() {
    const q = $(".ask input").value.replace(/\s/g, "");
    hits = all().filter((h) => !kind || h.kind === KINDS[kind]).map((h) => ({ ...h, m: match(h.name, q) })).filter((h) => h.m);
    if (q) hits.sort((a, b) => b.m.score - a.m.score);
    hits = hits.slice(0, 40);
    hit = 0;
    list();
  }
  function list() {
    $(".hits").innerHTML = hits.map((h, i) => `<button class="hit" role="option" data-hit="${i}" aria-selected="${i === hit}" tabindex="-1">${h.hex ? `<i class="swatch" style="width:18px;height:18px;border-radius:6px;background:${h.hex};box-shadow:0 0 0 1px var(--line)"></i>` : icon(h.ic)}<span>${h.m.out}</span><small>${escape(h.note)}</small></button>`).join("") || '<p style="padding:10px 12px 16px;color:var(--ink-2)">Nothing in stockroom has those letters.</p>';
    $(".hit[aria-selected=true]")?.scrollIntoView({ block: "nearest" });
  }

  // ---- Settings.
  function settings() {
    shut();
    const seg = (label, name, now, all) => segs(name, label, now, all).replaceAll("data-set=", "data-setting=");
    app.insertAdjacentHTML("beforeend", `<div class="veil"><div class="pop set" role="dialog" aria-label="Settings" style="max-width:520px"><h2>Settings</h2>
${seg("Theme", "theme", root.dataset.theme || "", [["", "System"], ["light", "Light"], ["dark", "Dark"]])}
${seg("Rows", "density", root.dataset.density || "", [["", "Comfortable"], ["compact", "Compact"]])}
${seg("Code size", "code", root.style.getPropertyValue("--code") || "14px", [["13px", "13"], ["14px", "14"], ["15px", "15"], ["17px", "17"]])}
<div class="f"><label for="f-editor">Editor command</label><div><span class="in"><input id="f-editor" value="code --goto {file}:{line}" autocomplete="off"></span></div></div>
<button class="btn" data-do="shut" style="justify-self:end;margin-top:12px">Done</button></div></div>`);
    $(".set button").focus();
  }

  // ---- Start, opening and the loader on its own.
  const RECENT = [["stockroom", "~/code/stockroom", "Today"], ["aura_weather", "~/code/byard/examples/aura_weather", "Yesterday"], ["controller_demo", "~/code/byard/examples/controller_demo", "Monday"], ["badge", "~/code/badge", "12 Dec"]];
  const whole = (html) => { $(".whole")?.remove(); app.insertAdjacentHTML("beforeend", `<div class="whole">${html}</div>`); marks($(".whole")); };
  function start() {
    shut();
    whole(`<div class="start"><div class="hello"><span class="aurora" style="--m:60px;margin:0 8px"></span><div><h1>Iris</h1><p>See your views while you write them, and your app while it runs.</p></div><button class="btn lit hand" data-do="opening">${icon("folder")}Open a folder</button></div>
<section><h2>Recent projects</h2><label class="in">${icon("search")}<input id="filter" placeholder="Filter by name or folder" aria-label="Filter the projects" autocomplete="off"></label><div id="recent"></div></section>
<section><h2>Running now</h2><button class="item" data-do="opening"><i class="live-dot"></i><span><b>badge</b><small>Started with byard dev, 4 min ago</small></span>Attach</button><p style="padding:8px 14px;color:var(--ink-3)">Apps you start with byard dev show up here on their own.</p></section></div>`);
    recent("");
    review_("start");
  }
  function recent(q) {
    $("#recent").innerHTML = RECENT.filter((r) => (r[0] + r[1]).includes(q)).map(([n, p, t]) => `<button class="item" data-do="opening">${icon("project")}<span><b>${n}</b><small>${p}</small></span><time>${t}</time></button>`).join("") || '<p style="padding:10px 14px;color:var(--ink-2)">No project has that in its name or folder.</p>';
  }
  function opening() {
    shut();
    timers.forEach(clearTimeout); timers = [];
    S.run = "off";
    bar(); side(); status();
    whole(`<div class="opening"><span class="aurora" data-work></span><h1>Opening stockroom</h1><p id="doing" role="status">Reading 5 files</p></div>`);
    review_("opening");
    later(() => { $("#doing").textContent = "Checking 5 views"; }, 1900);
    later(() => { $("#doing").textContent = "Drawing 6 previews"; }, 3900);
    later(() => { aurora($(".whole .aurora")).work(false); }, 5800);
    later(() => { $(".whole").classList.add("gone"); review_("design"); }, 6600);
    later(() => { $(".whole")?.remove(); }, 6900);
  }
  function loader() {
    shut();
    whole(`<div style="display:grid;justify-items:center"><div class="sizes">${[[22, "In the bar", "While something works behind."], [56, "In a panel", "While an app builds or connects."], [132, "On its own", "While a project opens."]].map(([m, t, p]) => `<figure style="--m:${m}px"><span class="aurora" data-work style="--m:${m}px"></span><figcaption><b>${t}</b>${p}</figcaption></figure>`).join("")}</div><p>It changes form only while there is work. When it is over it comes home and stays still.</p><button class="btn" data-do="rest" style="margin-top:20px">The work is over</button></div>`);
    review_("loader");
  }

  // ---- The moments, for the review.
  const MOMENTS = [["design", "Design"], ["code", "Code"], ["running", "Running"], ["start", "Start"], ["opening", "Opening"], ["loader", "Loader"]];
  function review_(now) {
    review.innerHTML = `<b>Iris</b>${MOMENTS.map(([m, t]) => `<button data-moment="${m}" aria-pressed="${m === now}">${t}</button>`).join("")}<button class="end" data-flip>${isDark() ? "Light" : "Dark"}</button>`;
  }
  function moment(m) {
    shut();
    if (m === "start") return start();
    if (m === "opening") return opening();
    if (m === "loader") return loader();
    timers.forEach(clearTimeout); timers = [];
    $(".whole")?.remove();
    S.mode = m === "code" ? "split" : "design";
    S.run = m === "running" ? "on" : "off";
    S.side = m === "running" ? "live" : "design";
    if (m === "running") S.right = true;
    S.file = m === "code" ? parts : main;
    S.sel = S.file.views[0].root.id;
    S.past = []; S.next = [];
    S.open.add(S.file.path).add(`view:${S.file.views[0].name}`);
    if (!S.tabs.includes(S.file)) S.tabs.push(S.file);
    paintAll();
    review_(m);
  }

  // ---- What each button does.
  function act(what, by) {
    const [d, arg] = what.split(" ");
    if (d === "menu") return menu(arg, by);
    if (d !== "shut" && by?.closest(".menu")) shut();
    const zoom = (z, fit = S.fit) => { S.fit = fit; S.zoom = Math.min(2, Math.max(0.5, z)); canvas(); refloat(); };
    ({
      left() { S.left = !S.left; bar(); canvas(); }, right() { S.right = !S.right; bar(); canvas(); },
      back() { const p = S.past.pop(); if (p) { S.next.push({ file: S.file, sel: S.sel }); go(p, false); } },
      forward() { const p = S.next.pop(); if (p) { S.past.push({ file: S.file, sel: S.sel }); go(p, false); } },
      search, settings, start, opening, run, stop, remove, twice, shut,
      reveal() { S.open.add("root").add("src").add(S.file.path); tree(); $(".node[aria-selected=true]")?.scrollIntoView({ block: "nearest" }); },
      fold() { S.open = new Set(["root", "src"]); tree(); },
      undo() { back(S.undo, S.redo); }, redo() { back(S.redo, S.undo); },
      up() { const f = find(S.sel); if (f?.up) go({ file: f.f, sel: f.up.id }); },
      unset() { S.unset = !S.unset; side(); },
      pad() { S.pad = !S.pad; canvas(); refloat(); }, both() { S.schemes = ["light", "dark"]; canvas(); refloat(); },
      in() { zoom(S.zoom + 0.25, false); }, out() { zoom(S.zoom - 0.25); }, actual() { zoom(1, !S.fit); },
      problems() { S.drawer = !S.drawer; status(); drawer(); },
      check() { check(); status(); say(S.problems.length ? `${S.problems.length} problem found` : "No problems"); },
      editor() { say(`${base(S.file.path)} is open in VS Code, and what you type there is drawn here`); },
      tocode() { S.mode = "split"; tabs(); work(); },
      aim() { S.picking = !S.picking; side(); },
      attach() { say("Attached to badge"); },
      rest() { const on = by.textContent !== "Work again"; for (const a of $$(".sizes .aurora")) aurora(a).work(!on); by.textContent = on ? "Work again" : "The work is over"; },
    })[d]?.();
  }

  // ---- Hands.
  addEventListener("click", (ev) => {
    const t = ev.target, on = (q) => t.closest(q);
    let b;
    if ((b = on("[data-moment]"))) return moment(b.dataset.moment);
    if (on("[data-flip]")) { theme(isDark() ? "light" : "dark"); return; }
    if (!app.contains(t)) return;
    if ($(".menu") && !on(".menu") && !on("[data-do^=menu]")) shut();
    if (t.classList.contains("veil")) return shut();
    if ((b = on("[data-hit]"))) { const h = hits[+b.dataset.hit]; shut(); return h.run(); }
    if ((b = on("[data-kind]"))) { kind = +b.dataset.kind; $$(".kinds button").forEach((x, i) => x.setAttribute("aria-pressed", i === kind)); $(".ask input").focus(); return results(); }
    if ((b = on("[data-setting]"))) {
      const { setting, to } = b.dataset;
      if (setting === "theme") theme(to); else if (setting === "density") { to ? (root.dataset.density = to) : delete root.dataset.density; } else root.style.setProperty("--code", to);
      const seg = b.parentElement;
      [...seg.children].forEach((x, i) => { x.setAttribute("aria-pressed", x === b); if (x === b) seg.style.setProperty("--at", i); });
      return;
    }
    if ((b = on("[data-place]"))) { const k = b.dataset.place; shut(); S.placing = S.placing === k ? null : k; if (S.placing) say(`Press where ${k} goes`); canvas(); refloat(); return; }
    if ((b = on("[data-do]"))) return act(b.dataset.do, b);
    if ((b = on("[data-row]"))) return press(+b.dataset.row, !!on("[data-twist]"));
    if ((b = on("[data-shut]"))) {
      const f = S.tabs[+b.dataset.shut];
      if (S.tabs.length < 2) return say("The last file stays open");
      S.tabs.splice(+b.dataset.shut, 1);
      return f === S.file ? go({ file: S.tabs[0], sel: null }) : tabs();
    }
    if ((b = on("[data-tab]"))) return go({ file: S.tabs[+b.dataset.tab], sel: null });
    if ((b = on("[data-mode]"))) { S.mode = b.dataset.mode; const seg = b.parentElement; seg.style.setProperty("--at", MODES.findIndex(([m]) => m === S.mode)); [...seg.children].forEach((x) => x.setAttribute("aria-pressed", x === b)); return work(); }
    if ((b = on("[data-side]"))) { S.side = b.dataset.side; return side(); }
    if ((b = on("[data-scheme]"))) {
      const now = new Set(schemes()), s = b.dataset.scheme;
      now.has(s) && now.size > 1 ? now.delete(s) : now.add(s);
      S.schemes = ["light", "dark"].filter((x) => now.has(x));
      canvas(); return refloat();
    }
    if ((b = on("[data-into]"))) { const v = viewOf(b.dataset.into); return go({ file: v.f, sel: v.v.root.id, view: v.v.name }); }
    if ((b = on("[data-choose]"))) return go({ file: S.file, sel: b.dataset.choose });
    if ((b = on("[data-row-of]"))) return go({ file: S.file, sel: null });
    if ((b = on("[data-problem]"))) { const p = S.problems[+b.dataset.problem]; return go({ file: p.file, sel: p.el, view: p.preview.view }); }
    if ((b = on("[data-fix]"))) { const p = S.problems[+b.dataset.fix]; step(); delete find(p.el).e.attrs.wrap; S.sel = p.el; S.file = p.file; changed(true); return say("The text wraps now", true); }
    if ((b = on("[data-frame]"))) { S.frame = +b.dataset.frame; $$("[data-frame]").forEach((x) => x.setAttribute("aria-pressed", x === b)); $("#frame").innerHTML = frame(); return; }
    if ((b = on("[data-add]"))) { const e = find(S.sel).e, n = b.dataset.add, d = UNSET[has[e.kind] ? "box" : "text"].find((u) => u[0] === n)[2]; step(); e.attrs[n] = d; if (n === "px") e.attrs.py = d; return changed(true); }
    if ((b = on("[data-wrap]"))) { shut(); return wrap(b.dataset.wrap); }
    if ((b = on("[data-set]"))) {
      const e = find(S.sel).e, { set, to } = b.dataset;
      step();
      if (set === "kind") e.kind = to; else if (set === "wrap") e.attrs.wrap = to === "true"; else e.attrs[set] = to;
      changed(set === "kind");
      const seg = b.parentElement;
      [...seg.children].forEach((x, i) => { x.setAttribute("aria-pressed", x === b); if (x === b) seg.style.setProperty("--at", i); });
      return;
    }
    if ((b = on(".ln"))) return b.dataset.of ? go({ file: S.file, sel: b.dataset.of }) : undefined;
    if ((b = on("#mini"))) { const el = on("[data-el]"); if (el && S.picking) { S.picking = false; go({ file: files[1], sel: el.dataset.el }); } return; }
    if ((b = on("#canvas"))) {
      if (on("[data-grip]")) return;
      const el = on("[data-el]");
      if (S.placing) return el ? place(el.dataset.el) : undefined;
      S.cell = on(".shot")?.dataset.key || "";
      if (el) return el.dataset.el === S.sel ? chosen() : go({ file: S.file, sel: el.dataset.el });
      if (!on("button")) return go({ file: S.file, sel: null });
    }
  });
  addEventListener("dblclick", (ev) => {
    const el = ev.target.closest?.("#canvas [data-el]"), e = el && find(el.dataset.el)?.e, v = e && viewOf(e.kind);
    if (v) go({ file: v.f, sel: v.v.root.id, view: v.v.name });
  });
  let under = null;
  app.addEventListener("pointermove", (ev) => {
    const hand = ev.target.closest?.(".hand");
    if (hand) { const r = hand.getBoundingClientRect(); hand.style.setProperty("--mx", `${ev.clientX - r.left}px`); hand.style.setProperty("--my", `${ev.clientY - r.top}px`); hand.style.setProperty("--heat", 1); }
    if (held && !hand) $$(".hand").forEach((h) => h.style.removeProperty("--heat"));
    const el = ev.target.closest?.("#canvas [data-el], #mini [data-el]");
    if (el === under) return;
    $$(".over").forEach((x) => x.classList.remove("over"));
    under = el;
    if (el && (el.closest("#canvas") || S.picking)) for (const x of $$(`[data-el="${el.dataset.el}"]`, el.closest(".shot"))) x.classList.add("over");
  });
  app.addEventListener("pointerout", (ev) => { const h = ev.target.closest?.(".hand"); if (h && !h.contains(ev.relatedTarget)) h.style.removeProperty("--heat"); });

  // Drags: a handle on the canvas, or the name of a number.
  let held = null;
  app.addEventListener("pointerdown", (ev) => {
    const g = ev.target.closest("[data-grip]"), d = ev.target.closest("[data-drag]");
    if (!g && !d) return;
    const name = (g || d).dataset.grip || (g || d).dataset.drag, e = find(S.sel).e;
    held = { name, e, x: ev.clientX, y: ev.clientY, from: +(e.attrs[name] ?? 0), down: g?.classList.contains("v"), each: g ? 1 / S.scale : name === "opacity" ? 0.005 : 0.5, moved: false };
    try { (d || app).setPointerCapture(ev.pointerId); } catch {}
    ev.preventDefault();
  });
  addEventListener("pointermove", (ev) => {
    if (!held) return;
    const by = held.down ? ev.clientY - held.y : ev.clientX - held.x;
    if (!held.moved && Math.abs(by) < 2) return;
    if (!held.moved) { step(); held.moved = true; }
    const max = +($(`[data-num="${held.name}"]`)?.dataset.max || 200), v = held.name === "opacity" ? Math.round((held.from + by * held.each) * 100) / 100 : Math.round(held.from + by * held.each);
    held.e.attrs[held.name] = Math.min(max, Math.max(0, v));
    const box = $(`[data-num="${held.name}"]`);
    if (box) box.value = held.e.attrs[held.name];
    changed(false);
  });
  addEventListener("pointerup", () => { if (held?.moved) { tabs(); if (!$(`[data-num="${held.name}"]`)) side(); } held = null; });

  // Typing: a number, an expression, the app's state, a filter.
  let typed = null;
  app.addEventListener("input", (ev) => {
    const t = ev.target, { num: n, expr, pick, state } = t.dataset;
    if (t.closest(".ask")) return results();
    if (t.id === "filter") return recent(t.value.trim());
    if (state) { S.title = t.value; $("#mini").innerHTML = mini(); return; }
    if (!n && !expr && !pick) return;
    const e = find(S.sel).e;
    if (typed !== t) { step(); typed = t; }
    if (n) { const v = parseFloat(t.value); if (Number.isNaN(v)) return; e.attrs[n] = Math.min(+t.dataset.max, Math.max(0, v)); } else put(e, expr || pick, t.value);
    if (pick) t.parentElement.querySelector(".swatch").style.background = tokens[isDark() ? "dark" : "light"][t.value];
    changed(false);
  });
  app.addEventListener("focusout", () => { typed = null; });

  addEventListener("keydown", (ev) => {
    const mod = ev.metaKey || ev.ctrlKey, field = /INPUT|SELECT/.test(ev.target.tagName), k = ev.key;
    if ($(".ask")) {
      if (k === "ArrowDown" || k === "ArrowUp") { hit = (hit + (k === "ArrowDown" ? 1 : -1) + hits.length) % (hits.length || 1); list(); ev.preventDefault(); return; }
      if (k === "Enter" && hits[hit]) { const h = hits[hit]; shut(); h.run(); ev.preventDefault(); return; }
    }
    if (k === "Escape") { if ($(".menu,.veil")) return shut(); if (S.placing) { S.placing = null; canvas(); return refloat(); } if (S.sel && !field) go({ file: S.file, sel: null }); return; }
    if ($(".whole")) return;
    if ((mod && k.toLowerCase() === "k") || (k === "/" && !field)) { ev.preventDefault(); return search(); }
    if (mod && k === ",") { ev.preventDefault(); return settings(); }
    const n = ev.target.dataset?.num;
    if (n && (k === "ArrowUp" || k === "ArrowDown")) {
      const by = (n === "opacity" ? 0.05 : ev.shiftKey ? 8 : 1) * (k === "ArrowUp" ? 1 : -1);
      ev.target.value = Math.max(0, Math.round((parseFloat(ev.target.value || 0) + by) * 100) / 100);
      ev.target.dispatchEvent(new Event("input", { bubbles: true }));
      return ev.preventDefault();
    }
    if (field) return;
    if (mod && k.toLowerCase() === "z") { ev.preventDefault(); return act(ev.shiftKey ? "redo" : "undo"); }
    if (mod && k.toLowerCase() === "d") { ev.preventDefault(); return twice(); }
    if (k === "Backspace" || k === "Delete") return remove();
    const row = ev.target.closest?.("[data-row]");
    if (row) {
      const i = +row.dataset.row, r = rows[i], to = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: rows.length - 1 }[k];
      if (to != null) { ev.preventDefault(); $(`[data-row="${to}"]`)?.focus(); }
      if (r.kids && ((k === "ArrowRight" && !S.open.has(r.key)) || (k === "ArrowLeft" && S.open.has(r.key)))) flip(r.key);
    }
    if (ev.target.matches?.("[data-tab]") && (k === "Enter" || k === " ")) { ev.preventDefault(); ev.target.click(); }
    if (ev.target.matches?.("[data-frame]") && (k === "ArrowLeft" || k === "ArrowRight")) { const b = $(`[data-frame="${S.frame + (k === "ArrowRight" ? 1 : -1)}"]`); if (b) { b.click(); b.focus(); } }
  });

  function theme(to) {
    to ? (root.dataset.theme = to) : delete root.dataset.theme;
  }
  function themed() { if ($("#canvas")) { canvas(); refloat(); } if (!$(".set")) side(); else $("#panel").innerHTML && side(); review_($("[aria-pressed=true]", review)?.dataset.moment); }
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", themed);
  new MutationObserver(themed).observe(root, { attributes: true, attributeFilter: ["data-theme"] });

  // Panels that would cover the work start closed.
  if (innerWidth < 1110) S.right = false;
  if (innerWidth < 790) S.left = false;
  let was = innerWidth;
  addEventListener("resize", () => { if (innerWidth < 1110 && was >= 1110) S.right = false; if (innerWidth < 790 && was >= 790) S.left = false; was = innerWidth; bar(); canvas(); });

  skeleton();
  const open = () => { check(); paintAll(); review_("design"); };
  open();
  document.fonts?.ready.then(open);
}

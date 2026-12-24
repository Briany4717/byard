"use strict";
{
  const PATH = {
    plus: "M10 4v12M4 10h12", minus: "M4 10h12", check: "M4 10.5l4 4 8-9", x: "M5 5l10 10M15 5L5 15", down: "M5 7.5l5 5 5-5", right: "M7.5 5l5 5-5 5", left: "M12.5 5l-5 5 5 5", back: "M16 10H4M9 5l-5 5 5 5",
    search: "M9 15A6 6 0 1 0 9 3a6 6 0 0 0 0 12zM13.5 13.5L17 17", heart: "M10 16.5S3 12.4 3 7.6A3.6 3.6 0 0 1 10 6a3.6 3.6 0 0 1 7 1.6c0 4.8-7 8.9-7 8.9z", star: "M10 3l2.1 4.6 5 .6-3.7 3.4 1 5L10 14.100l-4.400 2.500 1-5L2.900 8.200l5-.6z",
    bell: "M5 13.500V9a5 5 0 0 1 10 0v4.500l1.500 1.500h-13zM8.500 17.500h3", home: "M3.500 9.500L10 4l6.500 5.500V16h-4.500v-4h-4v4H3.500z", user: "M10 9.500A3.200 3.200 0 1 0 10 3a3.200 3.200 0 0 0 0 6.500zM3.500 17a6.500 6.500 0 0 1 13 0", sliders: "M3 6h8M15 6h2M3 14h2M9 14h8M13 8a2 2 0 1 0 0-4 2 2 0 0 0 0 4zM7 16a2 2 0 1 0 0-4 2 2 0 0 0 0 4z",
    menu: "M3 6h14M3 10h14M3 14h14", more: "M10 5v.01M10 10v.01M10 15v.01", edit: "M4 16l.800-3.500L13 4.300l2.700 2.700-8.200 8.200zM11.500 5.800l2.700 2.700", trash: "M4 6h12M8 6V4h4v2M5.500 6l.700 10.500h7.600L14.500 6", copy: "M7 7h9v9H7zM4 13V4h9", mail: "M3 5h14v10H3zM3.500 5.500L10 11l6.500-5.500",
    image: "M3 4h14v12H3zM3.500 14l4-4 3 3 2-2 4 4M13 8v.01", calendar: "M3.500 5h13v11.500h-13zM3.500 8.500h13M7 3v3M13 3v3", moon: "M16 11.500A6.500 6.500 0 1 1 8.500 4a5 5 0 0 0 7.500 7.500z", eye: "M2.500 10S5 5 10 5s7.500 5 7.500 5-2.500 5-7.500 5-7.500-5-7.500-5zM10 12a2 2 0 1 0 0-4 2 2 0 0 0 0 4z", spin: "M10 3a7 7 0 1 0 7 7", info: "M10 17a7 7 0 1 0 0-14 7 7 0 0 0 0 14zM10 9.500V13M10 7v.01", bold: "M6 4h5a3 3 0 0 1 0 6H6zM6 10h6a3 3 0 0 1 0 6H6z", italic: "M8.500 4H14M6 16h5.500M11.500 4L8.500 16", underline: "M6 4v5.500a4 4 0 0 0 8 0V4M5 17h10", send: "M4 10L16.500 4 13 16.500 9.500 11z",
  };
  const ICON = (n) => `<svg class="ic i-${n}" viewBox="0 0 20 20" aria-hidden="true"><path d="${PATH[n]}"/></svg>`;
  const $ = (s, e = document) => e.querySelector(s), $$ = (s, e = document) => [...e.querySelectorAll(s)];
  const root = document.documentElement, calm = matchMedia("(prefers-reduced-motion: reduce)");

  // A press acts once; holding it repeats, faster and faster.
  function hold(b, act) {
    let timer = 0, held = false;
    const stop = () => clearTimeout(timer);
    b.addEventListener("pointerdown", (e) => {
      if (e.button) return;
      held = false;
      let gap = 170;
      const again = () => { held = true; act(); gap = Math.max(50, gap * 0.88); timer = setTimeout(again, gap); };
      timer = setTimeout(again, 420);
    });
    for (const n of ["pointerup", "pointerleave", "pointercancel"]) b.addEventListener(n, stop);
    b.addEventListener("contextmenu", (e) => e.preventDefault());
    b.addEventListener("click", () => { if (!held) act(); held = false; });
  }
  window.kit = { ICON, hold };

  const btn = (label, k = "", icon = "", more = "") => `<button class="btn ${k}" ${more}>${icon && ICON(icon)}${label}</button>`;
  const ib = (icon, label, more = "") => `<button class="ib" aria-label="${label}" ${more}>${ICON(icon)}</button>`;
  const opt = (type, label, more = "", k = "") => `<label class="opt"><input type="${type}" class="${k}" ${more}>${label}</label>`;
  const seg = (names, on, label) => `<div class="seg" role="group" aria-label="${label}" data-one="aria-pressed">${names.map((n, i) => `<button aria-pressed="${i === on}">${n}</button>`).join("")}</div>`;
  const nav = (items, on = 0) => `<div class="nav" role="tablist" data-one="aria-selected">${items.map(([i, n], k) => `<button role="tab" aria-selected="${k === on}">${ICON(i)}<span>${n}</span></button>`).join("")}</div>`;
  const items = (list) => list.map(([i, n]) => (i ? `<button role="menuitem">${ICON(i)}${n}</button>` : "<hr>")).join("");
  const PLACES = [["home", "Home"], ["search", "Search"], ["bell", "Updates"], ["user", "You"]];

  // name, what it is for, the specimen, its size
  const LIBRARY = [
    ["Actions", [
      ["Button", "One action. Only one is lit on a screen.", btn("Save", "lit") + btn("Preview", "tone") + btn("Share") + btn("Edit", "line") + btn("Cancel", "bare"), "w8"],
      ["Sizes and states", "Large for a thumb, small for a list.", btn("Large", "l lit", "plus") + btn("Small", "s") + btn("Off", "", "", "disabled") + `<button class="btn tone busy" id="busy">${ICON("spin")}Saving</button>`],
      ["IconButton", "An action that needs no word. It can stay on.", ib("heart", "Like", 'data-flip aria-pressed="true"') + ib("star", "Save", 'data-flip aria-pressed="false"') + ib("edit", "Edit") + ib("trash", "Delete")],
      ["SplitButton", "The usual one on the left, the rest beside it.", `<div class="split">${btn("Send", "lit", "send")}<button class="btn lit" aria-label="More ways to send" aria-expanded="false" data-open>${ICON("down")}</button></div><div class="menu pane" style="top:calc(50% + 28px);--from:70% 0" role="menu">${items([["calendar", "Schedule"], ["copy", "Save a draft"]])}</div>`, "", "tall"],
      ["Fab", "A screen's main action. Open, it shows its own.", `<div class="fabs">${btn("Photo", "", "image")}${btn("Note", "", "edit")}<button class="fab" aria-label="New" aria-expanded="false" data-open>${ICON("plus")}</button></div>`, "", "tall"],
      ["Stepper", "Add or take away. Hold to repeat.", `<div class="stepper" data-stepper>${ib("minus", "Less")}<output>3</output>${ib("plus", "More")}</div>`],
      ["ButtonGroup", "One of a few. A single piece of glass, lit at the chosen one.", seg(["Day", "Week", "Month"], 1, "Range")],
      ["Toolbar", "Actions on what is being edited. It floats, so it is glass.", `<div class="tools pane">${ib("bold", "Bold", 'data-flip aria-pressed="true"')}${ib("italic", "Italic", 'data-flip aria-pressed="false"')}${ib("underline", "Underline", 'data-flip aria-pressed="false"')}${ib("image", "Image")}</div>`],
    ]],
    ["Selection", [
      ["Checkbox", "Several at once, or some of a group.", `<div>${opt("checkbox", "Wi-Fi", "checked")}${opt("checkbox", "Bluetooth")}${opt("checkbox", "Some of them", "data-some")}${opt("checkbox", "Not now", "disabled")}</div>`],
      ["RadioButton", "One of several. The chosen one lights up.", `<div role="radiogroup" aria-label="Plan">${opt("radio", "Free", 'name="plan"')}${opt("radio", "Pro", 'name="plan" checked')}${opt("radio", "Team", 'name="plan"')}</div>`],
      ["Switch", "A light in a slot: it crosses over and lights the glass.", `<div>${opt("checkbox", "Notifications", 'role="switch" checked', "sw")}${opt("checkbox", "Location", 'role="switch"', "sw")}${opt("checkbox", "Managed", 'role="switch" disabled', "sw")}</div>`],
      ["Chip", "Filter, suggest or take away.", `<div class="chips">${["Jazz", "Folk", "Ambient"].map((n, i) => `<button class="chip" data-flip aria-pressed="${i < 1}">${ICON("check")}${n}</button>`).join("")}<button class="chip">${ICON("calendar")}Add to calendar</button><button class="chip" data-gone aria-label="Remove Ada">Ada ${ICON("x")}</button></div>`],
      ["Slider", "A value is a line of light. It lights what is behind it.", `<label class="slide"><span>Volume <output>60</output></span><div class="scrub" data-slide><div class="fill"></div><div class="ticks"></div><b></b><input type="range" min="0" max="100" value="60"></div></label>`],
      ["RangeSlider", "Two lines, with the light between them.", `<div class="slide"><span>Price <output id="price"></output></span><div class="scrub two" data-two><div class="fill"></div><div class="ticks"></div><b class="from"></b><b></b><input type="range" min="0" max="100" value="25" aria-label="From"><input type="range" min="0" max="100" value="70" aria-label="To"></div></div>`],
    ]],
    ["Date and time", [
      ["DatePicker", "A day of the calendar.", `<div class="cal" id="cal"></div>`, "w6"],
      ["TimePicker", "The 24 hours on a rule. The buttons move it five minutes at a time.", `<div class="time" id="time"><div>${ib("minus", "Five minutes earlier")}<output></output>${ib("plus", "Five minutes later")}</div><div class="scrub"><div class="fill"></div><div class="ticks"></div><b></b><input type="range" min="0" max="1435" step="5" value="570" aria-label="Time"></div><p>${[0, 6, 12, 18, 24].map((h) => `<span style="--h:${h}">${h}</span>`).join("")}</p></div>`, "w6"],
    ]],
    ["Writing", [
      ["TextField", "The name stays outside, so it never covers what is written.", `<label class="field">Name<div><input id="f-name" value="Ada Lovelace"></div><small>As it appears on the invoice</small></label>`],
      ["With an error", "Says what is wrong and how to fix it.", `<label class="field bad">Email<div>${ICON("mail")}<input id="f-mail" value="ada@example" aria-invalid="true"></div><small>Add the ending, such as .com</small></label>`],
      ["SearchField", "Look through what is on screen.", `<label class="field pill"><div>${ICON("search")}<input id="f-search" type="search" placeholder="Search orders" aria-label="Search orders"></div></label>`],
      ["TextArea", "More than one line.", `<label class="field">Note<div><textarea id="f-note" rows="3" placeholder="Anything the courier should know"></textarea></div></label>`],
      ["Select", "One of a long list.", `<div class="field"><span id="l-city">City</span><button class="btn sel" aria-labelledby="l-city city" aria-expanded="false" data-open><span id="city">Nairobi</span>${ICON("down")}</button></div><div class="menu pane" style="left:24px;right:24px;bottom:16px;--from:50% 30%" role="menu" data-into="city">${["Tokyo", "Nairobi", "Santiago"].map((n) => `<button role="menuitemradio" aria-checked="${n === "Nairobi"}">${n}</button>`).join("")}</div>`, "", "tall"],
      ["CodeField", "A short code. It moves to the next box by itself.", `<div class="codebox" role="group" aria-label="Code">${[4, 7, "", "", ""].map((n, i) => `<input id="c${i}" inputmode="numeric" maxlength="1" value="${n}" aria-label="Digit ${i + 1}">`).join("")}</div>`],
    ]],
    ["Navigation", [
      ["AppBar", "Where you are and what you can do here.", `<div style="flex:1"><div class="bar">${ib("back", "Back")}<b>Orders</b>${ib("search", "Search")}${ib("more", "More")}</div><div class="beside" style="min-height:130px">12 orders this week</div></div>`, "w6", "flush"],
      ["Tabs", "Parts of one screen.", `<div style="flex:1;align-self:center;padding:0 16px"><div class="tabs" role="tablist" data-one="aria-selected">${["Flights", "Stays", "Cars"].map((n, i) => `<button role="tab" aria-selected="${i === 1}"><span>${n}</span></button>`).join("")}</div></div>`, "w6", "flush"],
      ["NavigationBar", "The main places, on a phone. The light is where you are.", `<div style="flex:1;align-self:end">${nav(PLACES)}</div>`, "", "flush"],
      ["NavigationRail", "The same ones, in a medium window.", `<div class="rail">${ib("menu", "Menu")}${nav(PLACES.slice(0, 3), 1)}</div><div class="beside">Search</div>`, "", "flush"],
      ["NavigationDrawer", "And in a wide one, with their names.", `<div class="draw" role="tablist" data-one="aria-selected">${[["mail", "Inbox", 4], ["star", "Starred", ""], ["send", "Sent", ""], ["trash", "Bin", ""]].map(([i, n, c], k) => `<button role="tab" aria-selected="${!k}">${ICON(i)}${n}<em>${c}</em></button>`).join("")}</div><div class="beside">Inbox</div>`, "", "flush"],
      ["Menu", "Actions that do not fit in view.", `<button class="btn" aria-expanded="false" data-open>Options ${ICON("down")}</button><div class="menu pane" style="top:112px;--from:50% 0" role="menu">${items([["edit", "Rename"], ["copy", "Duplicate"], [], ["trash", "Delete"]])}</div>`, "", "tall start"],
      ["Breadcrumbs", "The way here.", `<div class="crumbs"><button>Projects</button>${ICON("right")}<button>Byard</button>${ICON("right")}<button aria-current="page">Examples</button></div>`],
      ["Tooltip", "An icon's name, on hover.", `<span class="tip" role="tooltip">Duplicate</span>${ib("copy", "Duplicate", "data-open")}`],
    ]],
    ["Containers", [
      ["Card", "What belongs together. Plain, raised or pressable.", `<div class="card"><b>Plain</b><span>One step off the ground</span></div><div class="card up"><b>Raised</b><span>Over something else</span></div><button class="card tap"><b>Pressable</b><span>Takes you somewhere</span></button>`, "w8"],
      ["Dialog", "A decision before going on. It grows from its button, as in the examples.", `<div class="dlg pane"><h4>Delete the draft?</h4><p>You can get it back for 30 days.</p><div>${btn("Keep it")}${btn("Delete", "lit")}</div></div>`],
      ["List", "Rows of one kind. The chosen one rounds and lights up.", `<ul class="list" data-rows>${[["AL", "Ada Lovelace", "Proofs for March", "9:41"], ["GH", "Grace Hopper", "The compiler is ready", "8:20"], ["KJ", "Katherine Johnson", "Checked the numbers", "Mon"]].map(([a, n, m, t], i) => `<li><button class="row ${i === 1 ? "sel-on" : ""}"><span class="av">${a}</span><span>${n}<small>${m}</small></span><time>${t}</time></button></li>`).join("")}</ul>`, "w6"],
      ["Accordion", "Detail on request.", `<div class="folds">${[["When does it ship?", "Orders before noon leave the same day."], ["Can I change the address?", "Yes, until it leaves."], ["What if it breaks?", "Send a photo and we replace it."]].map(([q, a], i) => `<details class="fold" ${i ? "" : "open"}><summary>${q}${ICON("down")}</summary><p>${a}</p></details>`).join("")}</div>`, "w6"],
      ["BottomSheet", "Something more without leaving the screen. Press the handle.", `<div class="sheet pane"><button class="grab" data-open aria-expanded="false">Filters</button>${seg(["All", "New", "Used"], 0, "Condition")}${btn("Show 24", "lit")}</div>`, "w6", "tall start"],
      ["SideSheet", "The same, in a wide window.", `${btn("Details", "", "sliders", "data-open aria-expanded=false")}<aside class="side pane"><b>Order 1042</b><p style="color:var(--ink-2)">2 items, packed this morning.</p>${btn("Close", "", "", "data-shut")}</aside>`, "w6", "tall"],
      ["Carousel", "Several things to look at. Drag it.", `<div class="reel" tabindex="0" aria-label="Places">${[["Coast", 1], ["Forest", 2], ["Dunes", 3], ["Canyon", 4], ["Dusk", 5]].map(([n, k]) => `<div style="--k:var(--k${k})">${n}</div>`).join("")}</div>`, "w8", "flush"],
      ["Divider", "Set apart without a box.", `<div style="display:grid;gap:22px;width:100%;max-width:320px"><p>Quiet, between groups</p><hr class="div"><p>Lit, once per screen</p><hr class="glow"></div>`],
    ]],
    ["Feedback", [
      ["Aurora", "Something is working on the whole screen. The light falls from the top, goes through all five and goes out at the end.", `<canvas class="sky" id="sky" aria-hidden="true"></canvas><div class="job"><div><b>my_example</b><p id="say" role="status">Ready to build</p></div>${btn("Build", "lit", "", 'id="build"')}</div>`, "w12", "flush"],
      ["Snackbar", "It can be undone while light is left on its edge.", `${btn("Archive", "", "", "data-open data-for=4000")}<div class="snack pane" role="status">Order archived${btn("Undo", "bare s", "", "data-shut")}</div>`],
      ["Banner", "Something worth knowing, inside the page.", `<div class="note">${ICON("info")}<span>Your plan renews on 4 January.</span></div><div class="note bad-tone">${ICON("info")}<span>The card was declined. Try another one.</span></div>`, "w8", "col"],
      ["Badge", "How much is waiting, or that something is.", `<span class="badge" data-n="3">${ib("mail", "Mail, 3 new")}</span><span class="badge" data-n="">${ib("bell", "Alerts, something new")}</span><span class="badge" data-n="24">${ib("user", "Requests, 24")}</span>`],
      ["ProgressBar", "How far it has got, or that it is still going.", `<div class="meter" id="bar" role="progressbar" aria-label="Upload"><i></i></div><div class="meter any" role="progressbar" aria-label="Working"><i></i></div>`, "", "col"],
      ["ProgressRing", "The same in little room, with its figure.", `<div class="turn" id="ring" role="progressbar" aria-label="Upload"><canvas></canvas><output></output></div>`],
      ["Loader", "One light runs round the mark and leaves its five colours behind.", `<canvas class="loader" id="loader" role="img" aria-label="Loading"></canvas>`, "w6"],
      ["Skeleton", "The place of what is on its way.", `<div class="bone" aria-hidden="true"><i></i><i></i><i></i></div>`, "w6"],
    ]],
  ];
  $("#library").innerHTML = LIBRARY.map(([title, list]) => `<section class="lib"><h2>${title}</h2><div class="spec">${list.map(([n, use, html, size = "", k = ""]) => `<article class="${size}"><div class="demo ${k}">${html}</div><div><h3>${n}</h3><p>${use}</p></div></article>`).join("")}</div></section>`).join("");

  // Scheme, light and view.
  $("#scheme").innerHTML = ICON("moon");
  const lights = $("#lights"), NAMES = ["Azure", "Verdant", "Amber", "Coral", "Violet"], view = $("#components-view");
  let tone = 0;
  const wear = (n) => {
    view.style.setProperty("--s", `var(--s${n})`);
    view.style.setProperty("--tx", `var(--t${n})`);
view.style.setProperty("--g", `var(--g${n})`);
    tone = n - 1;
    light.again();
    $$("button", lights).forEach((b, i) => b.setAttribute("aria-checked", i + 1 === n));
  };
  lights.innerHTML = NAMES.map((n, i) => `<button role="radio" aria-label="${n}" style="--c:var(--s${i + 1})"></button>`).join("");
  $$("button", lights).forEach((b, i) => b.addEventListener("click", () => wear(i + 1)));
  wear(1);
  const show = () => {
    const lib = location.hash === "#components";
    view.hidden = !lib;
    $("#examples-view").hidden = lib;
    $$(".site a").forEach((a) => a.toggleAttribute("aria-current", (a.hash === "#components") === lib));
    scrollTo(0, 0);
  };
  addEventListener("hashchange", show);
  show();

  // Behaviour, by what an element says it does.
  const shut = (d) => { d.classList.remove("on"); $$("[aria-expanded]", d).forEach((b) => b.setAttribute("aria-expanded", false)); };
  const timers = new WeakMap();
  document.addEventListener("click", (e) => {
    const at = (s) => e.target.closest(s), demo = at(".demo"), b = at("button");
    for (const d of $$(".demo.on")) if (d !== demo) shut(d);
    if (!demo || !b) return;
    const one = at("[data-one]");
    if (one) { $$("button", one).forEach((x) => x.setAttribute(one.dataset.one, x === b)); return; }
    if (b.hasAttribute("data-flip")) b.setAttribute("aria-pressed", b.getAttribute("aria-pressed") !== "true");
    if (b.hasAttribute("data-gone")) b.remove();
    const rows = at("[data-rows]");
    if (rows) $$(".row", rows).forEach((x) => x.classList.toggle("sel-on", x === b));
    if (b.hasAttribute("data-open")) {
      const on = demo.classList.toggle("on");
      b.setAttribute("aria-expanded", on);
      clearTimeout(timers.get(demo));
      if (on && b.dataset.for) timers.set(demo, setTimeout(() => shut(demo), +b.dataset.for));
      return;
    }
    const menu = at(".menu");
    if (menu && menu.dataset.into) {
      $("#" + menu.dataset.into).textContent = b.textContent;
      $$("button", menu).forEach((x) => x.setAttribute("aria-checked", x === b));
    }
    if (menu || b.hasAttribute("data-shut") || at(".fabs")) shut(demo);
  });
  addEventListener("keydown", (e) => { if (e.key === "Escape") $$(".demo.on").forEach(shut); });
  $("[data-some]").indeterminate = true;
  for (const s of $$("[data-stepper]")) {
    const [less, more] = $$("button", s), out = $("output", s), add = (n) => { out.value = Math.max(0, +out.value + n); };
    hold(less, () => add(-1));
    hold(more, () => add(1));
  }
  for (const b of $$("[data-slide]")) {
    const i = $("input", b), out = $("output", b.parentElement);
    i.addEventListener("input", () => { out.value = i.value; });
    light.scrub(b);
  }
  {
    const two = $("[data-two]"), [a, z] = $$("input", two), out = $("#price");
    const set = (e) => {
      if (+a.value > z.value - 5) { if (e.target === z) z.value = +a.value + 5; else a.value = z.value - 5; }
      out.value = `${a.value} to ${z.value}`;
    };
    a.addEventListener("input", set);
    z.addEventListener("input", set);
    set({});
    light.scrub(two);
  }
  const cells = $$(".codebox input");
  cells.forEach((c, i) => {
    c.addEventListener("input", () => { c.value = c.value.replace(/\D/g, ""); if (c.value && cells[i + 1]) cells[i + 1].focus(); });
    c.addEventListener("keydown", (e) => { if (e.key === "Backspace" && !c.value && cells[i - 1]) cells[i - 1].focus(); });
  });
  // An upload that goes on by itself while it can be seen.
  {
    const bar = $("#bar"), turn = $("#ring"), out = $("output", turn), ring = light.ring($("canvas", turn), () => tone);
    let done = 42, timer = 0;
    const say = () => {
      bar.classList.toggle("back", !done);
      bar.style.setProperty("--z", done / 100);
      ring.set(done / 100);
      out.value = `${done}%`;
      for (const m of [bar, turn]) m.setAttribute("aria-valuenow", done);
    };
    const go = () => {
      done = done >= 100 ? 0 : Math.min(100, done + 3 + Math.floor(Math.random() * 9));
      say();
      timer = setTimeout(go, done >= 100 ? 1600 : 420);
    };
    say();
    const shown = new Set();
    for (const m of [bar, turn]) light.seen(m, (on) => {
      shown[on ? "add" : "delete"](m);
      clearTimeout(timer);
      if (shown.size && !light.calm.matches) timer = setTimeout(go, 500);
    });
  }

  {
    const go = $("#build"), say = $("#say"), sky = light.sky($("#sky"), () => tone);
    const STEPS = ["Checking types", "Compiling views", "Packing fonts", "Drawing the first frame"];
    let timers = [], busy = false, met = false;
    const tell = (s) => { say.textContent = s; if (!light.calm.matches) say.animate([{ opacity: 0, translate: "0 6px" }, { opacity: 1, translate: "0 0" }], { duration: 320, easing: "ease-out" }); };
    const end = (s) => { timers.forEach(clearTimeout); busy = false; sky.stop(); go.textContent = "Build"; tell(s); };
    const start = () => {
      busy = true;
      sky.start();
      go.textContent = "Stop";
      timers = STEPS.map((s, i) => setTimeout(() => tell(s), i * 1200)).concat(setTimeout(() => end("Built in 4.8 s"), 4800));
    };
    go.addEventListener("click", () => (busy ? end("Stopped") : start()));
    new IntersectionObserver(([e]) => { if (e.isIntersecting && !met) { met = true; setTimeout(() => { if (!busy) start(); }, 500); } }, { threshold: 0.6 }).observe($("#sky"));
  }

  // The calendar opens on today.
  {
    const now = new Date(), cal = $("#cal");
    let y = now.getFullYear(), m = now.getMonth(), pick = now.toDateString();
    const draw = () => {
      const first = (new Date(y, m, 1).getDay() + 6) % 7, days = new Date(y, m + 1, 0).getDate();
      const name = new Date(y, m, 1).toLocaleDateString("en", { month: "long", year: "numeric" });
      cal.innerHTML = `<header><b aria-live="polite">${name}</b>${ib("left", "Previous month")}${ib("right", "Next month")}</header><div class="days">${["M", "T", "W", "T", "F", "S", "S"].map((d) => `<span>${d}</span>`).join("")}${Array.from({ length: days }, (_, i) => {
        const d = new Date(y, m, i + 1).toDateString();
        return `<button ${i ? "" : `style="grid-column:${first + 1}"`} aria-pressed="${d === pick}" ${d === now.toDateString() ? 'aria-current="date"' : ""}>${i + 1}</button>`;
      }).join("")}</div>`;
      const [back, on] = $$("header button", cal), go = (n) => { const d = new Date(y, m + n, 1); y = d.getFullYear(); m = d.getMonth(); draw(); };
      back.addEventListener("click", () => go(-1));
      on.addEventListener("click", () => go(1));
      const all = $$(".days button", cal);
      all.forEach((b, i) => b.addEventListener("click", () => { pick = new Date(y, m, i + 1).toDateString(); all.forEach((x) => x.setAttribute("aria-pressed", x === b)); }));
    };
    draw();
  }
  {
    const box = $("#time"), i = $("input", box), out = $("output", box), [less, more] = $$("button", box);
const set = light.scrub($(".scrub", box));
    const say = () => { out.value = [Math.floor(i.value / 60), i.value % 60].map((n) => String(n).padStart(2, "0")).join(":"); i.setAttribute("aria-valuetext", out.value); };
    const add = (n) => { i.value = +i.value + n; say(); set(); };
    i.addEventListener("input", say);
    hold(less, () => add(-5));
    hold(more, () => add(5));
    say();
  }
  light.loader($("#loader"));
}
